//! Where one project stands: its version's state, read from origin's tags, the
//! GitHub release and the CHANGELOG. The single product and the train use the
//! same definition, so everything here takes the project's directory instead of
//! relying on the current one.

use crate::changelog::{self, Audience};
use crate::config::Config;
use crate::version::VersionFile;
use crate::{gh, pins, sh};
use anyhow::{Context, Result};
use std::path::Path;

/// The state of a project's current version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Its final tag and its final GitHub release exist.
    Released,
    /// Its final tag exists, its final GitHub release does not: a `--release`
    /// that was interrupted.
    Promoting,
    /// Not released, and its CHANGELOG entry is empty or missing: started by
    /// `--next`, with nothing to say yet.
    Empty,
    /// Not released, with release notes: it can be released.
    Open,
}

/// A project: its directory and its `release.yaml`.
#[derive(Clone, Copy)]
pub struct Project<'a> {
    pub root: &'a Path,
    pub cfg: &'a Config,
}

impl Project<'_> {
    fn git(&self, args: &[&str]) -> Result<String> {
        sh::capture("git", &[&["-C", sh::path_str(self.root)?], args].concat())
    }

    pub fn version(&self) -> Result<String> {
        VersionFile::new(&self.cfg.version)?.read(self.root)
    }

    /// The final tag of `version`.
    pub fn tag(&self, version: &str) -> String {
        format!("{}v{version}", self.cfg.tag_prefix)
    }

    /// The project's release tags (final and `-pre`) on origin.
    pub fn remote_tags(&self) -> Result<Vec<String>> {
        let pattern = format!("refs/tags/{}v*", self.cfg.tag_prefix);
        let out = self.git(&["ls-remote", "--tags", "origin", &pattern])?;
        let mut tags: Vec<String> = out
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(_, r)| r.trim_start_matches("refs/tags/").trim_end_matches("^{}").to_string())
            .collect();
        tags.dedup();
        Ok(tags)
    }

    /// The newest final release among `tags`.
    pub fn last_final(&self, tags: &[String]) -> Option<String> {
        tags.iter()
            .filter(|t| !pins::is_pre(t))
            .filter_map(|t| pins::version_of(t, &self.cfg.tag_prefix).map(|v| (v, t.clone())))
            .max()
            .map(|(_, t)| t)
    }

    /// The release notes of its current version, as GitHub gets them. Empty
    /// if there is no CHANGELOG entry or nothing in it.
    pub fn notes(&self) -> Result<String> {
        let path = self.root.join(&self.cfg.changelog.file);
        let text = std::fs::read_to_string(&path).with_context(|| format!("{} not found", path.display()))?;
        changelog::for_audience(&changelog::notes(&text, &self.version()?), Audience::GitHub)
    }

    /// The state of the current version, given origin's `tags`.
    pub fn phase(&self, tags: &[String]) -> Result<Phase> {
        let tag = self.tag(&self.version()?);
        if tags.contains(&tag) {
            let done = gh::view_in(self.root, &tag)?.is_some_and(|r| !r.is_prerelease && !r.is_draft);
            return Ok(if done { Phase::Released } else { Phase::Promoting });
        }
        Ok(if self.notes()?.is_empty() { Phase::Empty } else { Phase::Open })
    }

    /// Bring origin's `tag` here: it may only be there.
    pub fn fetch_tag(&self, tag: &str) -> Result<()> {
        let spec = format!("+refs/tags/{tag}:refs/tags/{tag}");
        self.git(&["fetch", "-q", "origin", &spec]).map(drop)
    }

    /// Commits since `tag` (None: since the start) that touch the project's
    /// directory or what its pins write, leaving out the ones ReleaseIt makes
    /// itself.
    pub fn commits_since(&self, tag: Option<&str>) -> Result<usize> {
        if let Some(t) = tag {
            self.fetch_tag(t)?;
        }
        let range = tag.map_or("HEAD".to_string(), |t| format!("{t}..HEAD"));
        let pin_files = self.pin_files();
        let mut args = vec!["log", "--format=%s", &range, "--", "."];
        args.extend(pin_files.iter().map(String::as_str));
        let subjects = self.git(&args)?;
        Ok(subjects.lines().filter(|s| !s.is_empty() && !is_bookkeeping(s)).count())
    }

    pub fn pin_files(&self) -> Vec<String> {
        self.cfg.pins.iter().flat_map(|p| p.files.iter().map(|f| f.display().to_string())).collect()
    }

    /// The files of the project's directory that differ from its release `tag`.
    /// Contents, not commits: on dev branching the tag is on main's squash
    /// commit, not in HEAD's history.
    pub fn changed_since(&self, tag: &str) -> Result<Vec<String>> {
        self.fetch_tag(tag)?;
        let out = self.git(&["diff", "--name-only", tag, "HEAD", "--", "."])?;
        Ok(out.lines().map(String::from).collect())
    }

    /// Why a version in `phase` has nothing to pre-release or release; None
    /// when it has.
    pub fn nothing_to_release(&self, phase: Phase, tags: &[String]) -> Result<Option<String>> {
        let (name, v) = (&self.cfg.name, self.version()?);
        Ok(match phase {
            Phase::Open | Phase::Promoting => None,
            Phase::Released => {
                let changed = self.changed_since(&self.tag(&v))?.len();
                let mut s = format!("{name} {v} is released; nothing to do. `release --next` starts the next version.");
                if changed > 0 {
                    s.push_str(&format!("\nWarning: {changed} file(s) changed since {}: they are in no version yet.", self.tag(&v)));
                }
                Some(s)
            }
            Phase::Empty => {
                let last = self.last_final(tags);
                let commits = self.commits_since(last.as_deref())?;
                let file = self.cfg.changelog.file.display();
                let mut s = format!("{name} {v} has nothing to release: no '## [{v}]' entry (or an empty one) in {file}.");
                if commits > 0 {
                    s.push_str(&format!(
                        "\nWarning: {commits} commit(s) since {}: if they belong in the release notes, add them to {file}.",
                        last.as_deref().unwrap_or("the start")
                    ));
                }
                Some(s)
            }
        })
    }
}

/// A commit ReleaseIt makes on its own (`--next`, `--rc`, `--reopen`).
pub fn is_bookkeeping(subject: &str) -> bool {
    (subject.starts_with("Bump ") && subject.contains("version to "))
        || (subject.starts_with("Set ") && subject.contains(" release date to "))
        || (subject.starts_with("Reopen ") && subject.ends_with(" CHANGELOG entry"))
}
