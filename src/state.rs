//! Where one project stands: its version's state, read from origin's tags, the
//! GitHub release and the CHANGELOG. The single product and the train use the
//! same definition, so everything here takes the project's directory instead of
//! relying on the current one.

use crate::changelog::{self, Audience};
use crate::config::Config;
use crate::git::{self, Tags};
use crate::version::VersionFile;
use crate::{gh, pins, sh};
use anyhow::{Context, Result};
use std::path::Path;

/// The state of a project's current version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// Its final tag and, unless `publish: none`, its final GitHub release exist.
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

/// The state of the current version's pre-release; current ones with the commit
/// the `-pre` tag names on origin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pre {
    /// Origin has no `-pre` tag.
    None,
    /// The project changed since the tag: these files (`files_since`).
    Outdated(Option<Vec<String>>),
    /// The tag is current, but its build was not finished and published: the
    /// pre-release does not name the tag's commit as built.
    Unfinished(String),
    /// Built from the tag's commit, published, and current.
    Finished(String),
}

/// A project: its directory and its `release.yaml`.
#[derive(Clone, Copy)]
pub struct Project<'a> {
    pub root: &'a Path,
    pub cfg: &'a Config,
}

impl Project<'_> {
    fn git(&self, args: &[&str]) -> Result<String> {
        git::capture_in(self.root, args)
    }

    /// The project's directory from its repository's top: "" or ending in "/".
    fn own_dir(&self) -> Result<String> {
        self.git(&["rev-parse", "--show-prefix"])
    }

    pub fn version(&self) -> Result<String> {
        VersionFile::new(&self.cfg.version)?.read(self.root)
    }

    /// The final tag of `version`.
    pub fn tag(&self, version: &str) -> String {
        format!("{}v{version}", self.cfg.tag_prefix)
    }

    /// The project's release tags (final and `-pre`) on origin.
    pub fn remote_tags(&self) -> Result<Tags> {
        git::remote_tags(self.root, "origin", &[&format!("refs/tags/{}v*", self.cfg.tag_prefix)])
    }

    /// The newest final release among `tags`.
    pub fn last_final(&self, tags: &Tags) -> Option<String> {
        pins::newest(tags.keys().map(String::as_str).filter(|t| !pins::is_pre(t)), &self.cfg.tag_prefix)
    }

    /// The release notes of its current version, as GitHub gets them. Empty
    /// if there is no CHANGELOG entry or nothing in it.
    pub fn notes(&self) -> Result<String> {
        let path = self.root.join(&self.cfg.changelog.file);
        let text = std::fs::read_to_string(&path).with_context(|| format!("{} not found", path.display()))?;
        changelog::for_audience(&changelog::notes(&text, &self.version()?), Audience::GitHub)
    }

    /// The state of the current version, given origin's `tags`.
    pub fn phase(&self, tags: &Tags) -> Result<Phase> {
        let tag = self.tag(&self.version()?);
        if tags.contains_key(&tag) {
            let done = !self.cfg.publishes()
                || gh::view_in(self.root, &tag)?.is_some_and(|r| !r.is_prerelease && !r.is_draft);
            return Ok(if done { Phase::Released } else { Phase::Promoting });
        }
        Ok(if self.notes()?.is_empty() { Phase::Empty } else { Phase::Open })
    }

    /// The state of the current version's pre-release, given origin's `tags`.
    pub fn pre(&self, tags: &Tags) -> Result<Pre> {
        let tag = pins::pre_tag(&self.tag(&self.version()?));
        let Some(commit) = tags.get(&tag) else {
            return Ok(Pre::None);
        };
        if !self.has_commit(commit)? {
            self.fetch_tag(&tag)?;
        }
        match self.files_since(commit)? {
            Some(files) if files.is_empty() => {}
            changed => return Ok(Pre::Outdated(changed)),
        }
        if !self.cfg.publishes() {
            return Ok(Pre::Finished(commit.clone())); // the tag is all there is
        }
        let built = gh::view_in(self.root, &tag)?.filter(|r| r.is_prerelease).and_then(|r| r.built_commit());
        let commit = commit.clone();
        Ok(if built.is_some_and(|b| b == commit) { Pre::Finished(commit) } else { Pre::Unfinished(commit) })
    }

    /// The files (from the repository's top) the commits from `commit` to HEAD
    /// touch, without other products': in a repository with several products a
    /// commit to one leaves the others' builds current. None when the history
    /// was rewritten since, or a commit touches nothing at all (made to build
    /// again).
    fn files_since(&self, commit: &str) -> Result<Option<Vec<String>>> {
        if !git::head_contains(self.root, commit)? {
            return Ok(None);
        }
        let log = self.git(&["log", "-m", "--first-parent", "--format=%x00", "--name-only", &format!("{commit}..HEAD"), "--", ":/"])?;
        // Without a path git lists the empty commits too.
        let all = self.git(&["rev-list", "--count", "--first-parent", &format!("{commit}..HEAD")])?;
        if log.split('\0').skip(1).count().to_string() != all {
            return Ok(None);
        }
        let mut files = self.without_others(log.split(['\0', '\n']))?;
        files.sort();
        files.dedup();
        Ok(Some(files))
    }

    /// `files` (from the repository's top) without other products'.
    fn without_others<'f>(&self, files: impl Iterator<Item = &'f str>) -> Result<Vec<String>> {
        let own = self.own_dir()?;
        let products = self.products()?;
        Ok(files.filter(|f| !f.is_empty() && !of_another(f, &own, &products)).map(String::from).collect())
    }

    /// The project's share of the uncommitted files `dirty` (as `git status`
    /// names them).
    pub fn own_dirty(&self, dirty: &[String]) -> Result<Vec<String>> {
        // "old -> new" of a rename; names with special characters are quoted.
        self.without_others(dirty.iter().map(|f| f.rsplit(" -> ").next().unwrap_or(f).trim_matches('"')))
    }

    /// The project's files that commits on the upstream branch change and the
    /// checkout does not have.
    pub fn incoming(&self) -> Result<Vec<String>> {
        self.without_others(self.git(&["diff", "--name-only", "HEAD...@{u}", "--", ":/"])?.lines())
    }

    /// `files` (from the top) in the project's own directory.
    pub fn in_own_dir(&self, files: Vec<String>) -> Result<Vec<String>> {
        let own = self.own_dir()?;
        Ok(files.into_iter().filter(|f| f.starts_with(&own)).collect())
    }

    /// The directories of the repository's products, "" for its top.
    fn products(&self) -> Result<Vec<String>> {
        let out = self.git(&["ls-files", "--full-name", "--", ":/release.yaml", ":/**/release.yaml"])?;
        Ok(out.lines().filter_map(|p| p.strip_suffix(crate::config::FILE_NAME)).map(String::from).collect())
    }

    /// How many files of the repository that belong to no product changed
    /// since the release `tag`: 0 in a repository that is one project.
    pub fn shared_since(&self, tag: &str) -> Result<usize> {
        let own = self.own_dir()?;
        if own.is_empty() {
            return Ok(0);
        }
        let out = self.git(&["diff", "--name-only", tag, "HEAD", "--", ":/"])?;
        Ok(self.without_others(out.lines())?.iter().filter(|f| !f.starts_with(&own)).count())
    }

    /// Whether the project's pins write all of `files` (from the top).
    pub fn all_pin_files(&self, files: &[String]) -> Result<bool> {
        let own = self.own_dir()?;
        Ok(files.iter().all(|f| self.cfg.pins.iter().any(|p| pins::writes(p, &own, f))))
    }

    /// Bring origin's `tag` here: it may only be there.
    pub fn fetch_tag(&self, tag: &str) -> Result<()> {
        let spec = format!("+refs/tags/{tag}:refs/tags/{tag}");
        self.git(&["fetch", "-q", "origin", &spec]).map(drop)
    }

    fn has_commit(&self, commit: &str) -> Result<bool> {
        Ok(sh::succeeds("git", &["-C", sh::path_str(self.root)?, "cat-file", "-e", &format!("{commit}^{{commit}}")]))
    }

    /// The final tag `tag`, from origin if it is not here. Final tags don't move.
    pub fn need_final_tag(&self, tag: &str) -> Result<()> {
        if self.has_commit(&format!("refs/tags/{tag}"))? { Ok(()) } else { self.fetch_tag(tag) }
    }

    /// Commits since `tag` (None: since the start) that touch the project's
    /// directory or what its pins write, leaving out the ones ReleaseIt makes
    /// itself.
    pub fn commits_since(&self, tag: Option<&str>) -> Result<usize> {
        if let Some(t) = tag {
            self.need_final_tag(t)?;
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
        self.need_final_tag(tag)?;
        let out = self.git(&["diff", "--name-only", tag, "HEAD", "--", "."])?;
        Ok(out.lines().map(String::from).collect())
    }

    /// Why a version in `phase` has nothing to pre-release or release; None
    /// when it has.
    pub fn nothing_to_release(&self, phase: Phase, tags: &Tags) -> Result<Option<String>> {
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

/// Whether `file` belongs to another product than the one in directory `own`:
/// the nearest directory with a `release.yaml` (`products`, each "" or ending
/// in "/") above it is that product's. The repository's top is everybody's.
fn of_another(file: &str, own: &str, products: &[String]) -> bool {
    products.iter().filter(|d| file.starts_with(d.as_str())).max_by_key(|d| d.len()).is_some_and(|d| !d.is_empty() && d != own)
}

/// The subjects of the commits ReleaseIt makes, which `is_own_commit` knows.
/// `product`: named where several share the branch.
pub fn bump_subject(product: Option<&str>, next: &str) -> String {
    format!("Bump {}version to {next}", product.map(|p| format!("{p} ")).unwrap_or_default())
}

pub fn date_subject(version: &str, date: &str) -> String {
    format!("Set {version} release date to {date}")
}

pub fn reopen_subject(version: &str) -> String {
    format!("Reopen {version} CHANGELOG entry")
}

pub fn pin_subject(pin: &str, tag: &str) -> String {
    format!("Pin {pin} to {tag}")
}

/// A commit ReleaseIt makes: bookkeeping, or a re-pin.
pub fn is_own_commit(subject: &str) -> bool {
    let pins_a_version = |s: &str| {
        s.rsplit_once(" to ").and_then(|(_, tag)| pins::version_of(&tag[tag.rfind('v')?..], "")).is_some()
    };
    is_bookkeeping(subject) || subject.strip_prefix("Pin ").is_some_and(pins_a_version)
}

/// A commit ReleaseIt makes on its own (`--next`, `--rc`, `--reopen`).
fn is_bookkeeping(subject: &str) -> bool {
    (subject.starts_with("Bump ") && subject.contains("version to "))
        || (subject.starts_with("Set ") && subject.contains(" release date to "))
        || (subject.starts_with("Reopen ") && subject.ends_with(" CHANGELOG entry"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_commits_are_known() {
        for s in [
            bump_subject(None, "1.1.0"),
            bump_subject(Some("Calc-U-1600"), "1.1.0"),
            date_subject("1.1.0", "2026-12-18"),
            reopen_subject("1.1.0"),
        ] {
            assert!(is_bookkeeping(&s) && is_own_commit(&s), "{s}");
        }
        assert!(!is_bookkeeping("Fix the version check"));
        // A re-pin is work for the release notes, but none to simplify.
        for s in [pin_subject("up", "v1.0.0"), pin_subject("up", "up-v1.0.0-pre")] {
            assert!(is_own_commit(&s) && !is_bookkeeping(&s), "{s}");
        }
        for s in ["Pin the header to the top", "Pin the header to every view", "Move up to v1.0.0", ""] {
            assert!(!is_own_commit(s), "{s}");
        }
    }

    #[test]
    fn files_of_other_products() {
        let products = ["products/a/", "products/b/"].map(String::from);
        let with_top = ["", "products/a/"].map(String::from);
        assert!(of_another("products/b/x.c", "products/a/", &products));
        assert!(!of_another("products/a/x.c", "products/a/", &products));
        // Shared: everybody's.
        assert!(!of_another("vendor/lib/TAG", "products/a/", &products));
        assert!(!of_another("README.md", "", &with_top));
        assert!(of_another("products/a/x.c", "", &with_top));
    }
}
