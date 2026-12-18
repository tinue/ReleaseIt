//! The train file: its members, read from their repositories, their order and
//! the selection of some of them.

use crate::config::{Config, PinCfg};
use crate::pins;
use crate::sh;
use crate::version::VersionFile;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "release-train.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TrainFile {
    /// Names for sets of members, usable wherever a member name is
    /// (`--only`, `--skip`, `--pin-only`).
    #[serde(default)]
    pub(super) groups: BTreeMap<String, Vec<String>>,
    pub(super) members: Vec<MemberCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MemberCfg {
    pub(super) name: String,
    /// Relative to the train file.
    pub(super) path: PathBuf,
    /// false: no release of its own (a website): its pins only, from here;
    /// `run` shows its re-pins and leaves them to the member's own procedure.
    #[serde(default = "yes")]
    pub(super) release: bool,
    /// The pins of a member without a release.yaml.
    #[serde(default)]
    pub(super) pins: Vec<PinCfg>,
}

pub(super) fn yes() -> bool {
    true
}

/// A member, read from its repository.
pub(super) struct Member {
    pub(super) name: String,
    pub(super) root: PathBuf,
    /// `owner/repo` of its origin (or the URL of an origin elsewhere).
    pub(super) repo: String,
    pub(super) tag_prefix: String,
    /// None for a member without a release of its own.
    pub(super) cfg: Option<Config>,
    pub(super) pins: Vec<PinCfg>,
}

impl Member {
    pub(super) fn version(&self) -> Result<Option<String>> {
        match &self.cfg {
            Some(cfg) => Ok(Some(VersionFile::new(&cfg.version)?.read(&self.root)?)),
            None => Ok(None),
        }
    }

    pub(super) fn tag(&self, version: &str) -> String {
        format!("{}v{version}", self.tag_prefix)
    }

    /// The member's release tags (final and `-pre`) on origin.
    pub(super) fn remote_tags(&self) -> Result<Vec<String>> {
        let pattern = format!("refs/tags/{}v*", self.tag_prefix);
        let out = sh::capture(
            "git",
            &[
                "-C",
                sh::path_str(&self.root)?,
                "ls-remote",
                "--tags",
                "origin",
                &pattern,
            ],
        )?;
        let mut tags: Vec<String> = out
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(_, r)| {
                r.trim_start_matches("refs/tags/")
                    .trim_end_matches("^{}")
                    .to_string()
            })
            .collect();
        tags.dedup();
        Ok(tags)
    }

    pub(super) fn last_final(&self, tags: &[String]) -> Option<String> {
        tags.iter()
            .filter(|t| !pins::is_pre(t))
            .filter_map(|t| pins::version_of(t, &self.tag_prefix).map(|v| (v, t.clone())))
            .max()
            .map(|(_, t)| t)
    }

    /// Commits since `tag` that touch the member's directory, leaving out
    /// the ones ReleaseIt makes itself (version bump, release date, reopen):
    /// a version opened by `--next` with nothing in it has none.
    pub(super) fn commits_since(&self, tag: Option<&str>) -> Result<usize> {
        let root = sh::path_str(&self.root)?;
        let range = tag.map_or("HEAD".to_string(), |t| format!("{t}..HEAD"));
        if let Some(t) = tag {
            self.fetch_tag(t)?;
        }
        // The member's directory and what its pins write (a library vendored
        // beside several products: a re-pin there is work for each of them).
        let mut args: Vec<String> = ["-C", root, "log", "--format=%s", &range, "--", "."].map(String::from).to_vec();
        args.extend(self.pin_files());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let subjects = sh::capture("git", &args)?;
        Ok(subjects
            .lines()
            .filter(|s| !s.is_empty() && !is_bookkeeping(s))
            .count())
    }

    /// The tag may only be on origin.
    pub(super) fn fetch_tag(&self, tag: &str) -> Result<()> {
        let _ = sh::try_capture(
            "git",
            &["-C", sh::path_str(&self.root)?, "fetch", "-q", "origin", &format!("refs/tags/{tag}:refs/tags/{tag}")],
        );
        Ok(())
    }

    pub(super) fn pin_files(&self) -> impl Iterator<Item = String> + '_ {
        self.pins.iter().flat_map(|p| p.files.iter().map(|f| f.display().to_string()))
    }

    /// The commit its `-pre` tag of `version` names on origin, if any.
    pub(super) fn pre_commit(&self, version: &str) -> Result<Option<String>> {
        let tag = format!("refs/tags/{}-pre", self.tag(version));
        let peeled = format!("{tag}^{{}}");
        let out = sh::capture(
            "git",
            &["-C", sh::path_str(&self.root)?, "ls-remote", "origin", &tag, &peeled],
        )?;
        let refs: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
        let pick = |name: &str| refs.iter().find(|(_, r)| *r == name).map(|(sha, _)| sha.to_string());
        Ok(pick(&peeled).or_else(|| pick(&tag)))
    }

    /// Whether origin's `-pre` tag of `version` is at HEAD: pre-released as it is.
    pub(super) fn pre_at_head(&self, version: &str) -> Result<bool> {
        let Some(pre) = self.pre_commit(version)? else {
            return Ok(false);
        };
        let head = sh::capture("git", &["-C", sh::path_str(&self.root)?, "rev-parse", "HEAD"])?;
        Ok(pre.eq_ignore_ascii_case(&head))
    }

    /// Whether what its pins write differs from its release `tag`: outside
    /// its directory (a library vendored beside several products), another
    /// member's re-pin is a re-pin of this one too. Contents, not commits:
    /// on dev branching the tag is on main's squash-merge, not on HEAD's
    /// history.
    pub(super) fn pins_changed_since(&self, tag: &str) -> Result<bool> {
        if self.pins.is_empty() {
            return Ok(false);
        }
        self.fetch_tag(tag)?;
        let mut args: Vec<String> =
            ["-C", sh::path_str(&self.root)?, "diff", "--name-only", tag, "HEAD", "--"].map(String::from).to_vec();
        args.extend(self.pin_files());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(!sh::capture("git", &args)?.is_empty())
    }

    /// The release notes of its current version: the CHANGELOG section, as
    /// GitHub gets it. Empty if there is none or it is empty.
    pub(super) fn notes(&self) -> Result<String> {
        let (Some(cfg), Some(v)) = (&self.cfg, self.version()?) else {
            return Ok(String::new());
        };
        let path = self.root.join(&cfg.changelog.file);
        let text = std::fs::read_to_string(&path).with_context(|| format!("{} not found", path.display()))?;
        crate::changelog::for_audience(&crate::changelog::notes(&text, &v), crate::changelog::Audience::GitHub)
    }
}

/// A commit ReleaseIt makes on its own (`--next`, `--rc`, `--reopen`).
pub(super) fn is_bookkeeping(subject: &str) -> bool {
    (subject.starts_with("Bump ") && subject.contains("version to "))
        || (subject.starts_with("Set ") && subject.contains(" release date to "))
        || (subject.starts_with("Reopen ") && subject.ends_with(" CHANGELOG entry"))
}

/// `owner/repo` of a GitHub remote URL.
pub(super) fn repo_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    Some(
        rest.trim_end_matches('/')
            .trim_end_matches(".git")
            .to_string(),
    )
}

/// The members and the groups (each checked to name members only).
pub(super) type Groups = BTreeMap<String, Vec<String>>;

pub(super) fn load(file: &Path) -> Result<Vec<Member>> {
    Ok(load_all(file)?.0)
}

pub(super) fn load_all(file: &Path) -> Result<(Vec<Member>, Groups)> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let train: TrainFile =
        serde_yaml_ng::from_str(&text).with_context(|| format!("invalid {}", file.display()))?;
    let base = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut members: Vec<Member> = Vec::new();
    for m in train.members {
        if members.iter().any(|x| x.name == m.name) {
            bail!("{}: member `{}` twice", file.display(), m.name);
        }
        let dir = base.join(&m.path);
        let dir_s = sh::path_str(&dir)?;
        let top = sh::capture("git", &["-C", dir_s, "rev-parse", "--show-toplevel"]).with_context(
            || {
                format!(
                    "member {}: {} is not in a git repository",
                    m.name,
                    dir.display()
                )
            },
        )?;
        let has_cfg = dir.join(crate::config::FILE_NAME).is_file();
        let root = if has_cfg {
            std::fs::canonicalize(&dir)?
        } else {
            PathBuf::from(top)
        };
        let url = sh::capture("git", &["-C", dir_s, "remote", "get-url", "origin"])?;
        let repo = repo_of(&url).unwrap_or(url);
        if m.release && !m.pins.is_empty() {
            bail!(
                "member {}: its pins belong into its release.yaml (pins here are for `release: false`)",
                m.name
            );
        }
        let cfg = if m.release {
            Some(Config::load(&root).with_context(|| format!("member {}", m.name))?)
        } else {
            None
        };
        for p in &m.pins {
            p.validate()?;
        }
        let (tag_prefix, pins) = match &cfg {
            Some(c) => (c.tag_prefix.clone(), c.pins.clone()),
            None => (String::new(), m.pins),
        };
        members.push(Member {
            name: m.name,
            root,
            repo,
            tag_prefix,
            cfg,
            pins,
        });
    }
    for (g, names) in &train.groups {
        if members.iter().any(|m| &m.name == g) {
            bail!("{}: group `{g}` has a member's name", file.display());
        }
        for n in names {
            if !members.iter().any(|m| &m.name == n) {
                bail!("{}: group `{g}` names `{n}`, which is no member", file.display());
            }
        }
    }
    Ok((members, train.groups))
}

/// Member and group names as member names; an unknown name is an error.
pub(super) fn expand(names: &[String], members: &[Member], groups: &Groups, file: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for n in names {
        if let Some(g) = groups.get(n) {
            out.extend(g.iter().cloned());
        } else if members.iter().any(|m| &m.name == n) {
            out.push(n.clone());
        } else {
            bail!("no member or group `{n}` in {}", file.display());
        }
    }
    Ok(out)
}

/// The index of the member a pin points at, if it is in the train.
pub(super) fn upstream_of(members: &[Member], pin: &PinCfg) -> Option<usize> {
    members.iter().position(|m| {
        m.cfg.is_some()
            && m.tag_prefix == pin.tag_prefix
            && (m.repo.eq_ignore_ascii_case(&pin.repo)
                || pin.remote.as_deref() == Some(m.repo.as_str()))
    })
}

/// The members in the order of their pins (upstreams first), keeping the
/// file's order among independent ones.
pub(super) fn order(members: &[Member]) -> Result<Vec<usize>> {
    let deps: Vec<Vec<usize>> = members
        .iter()
        .map(|m| {
            m.pins
                .iter()
                .filter_map(|p| upstream_of(members, p))
                .collect()
        })
        .collect();
    let mut done: Vec<usize> = Vec::new();
    while done.len() < members.len() {
        match (0..members.len())
            .find(|&i| !done.contains(&i) && deps[i].iter().all(|d| done.contains(d)))
        {
            Some(i) => done.push(i),
            None => {
                let left: Vec<&str> = (0..members.len())
                    .filter(|i| !done.contains(i))
                    .map(|i| members[i].name.as_str())
                    .collect();
                bail!("the members' pins form a cycle among: {}", left.join(", "));
            }
        }
    }
    Ok(done)
}

/// The members to work on, in train order: from `from` on, `only` (if
/// given) and not `skip`, as member names (groups expanded).
pub(super) fn select(
    members: &[Member],
    groups: &Groups,
    file: &Path,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
) -> Result<Vec<usize>> {
    let only = expand(only, members, groups, file)?;
    let skip = expand(skip, members, groups, file)?;
    if let Some(f) = from
        && !members.iter().any(|m| m.name == f)
    {
        bail!("no member `{f}` in {}", file.display());
    }
    let ordered = order(members)?;
    let start = from.map_or(0, |f| ordered.iter().position(|&i| members[i].name == f).unwrap_or(0));
    Ok(ordered[start..]
        .iter()
        .copied()
        .filter(|&i| (only.is_empty() || only.contains(&members[i].name)) && !skip.contains(&members[i].name))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_urls() {
        assert_eq!(
            repo_of("git@github.com:tinue/Calc-U-Asm.git").as_deref(),
            Some("tinue/Calc-U-Asm")
        );
        assert_eq!(
            repo_of("https://github.com/tinue/Calc-U").as_deref(),
            Some("tinue/Calc-U")
        );
        assert_eq!(repo_of("/tmp/origin.git"), None);
    }
}
