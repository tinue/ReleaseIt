//! What the train has to know about its members, read from their checkouts,
//! origin and GitHub. `plan` decides from these facts alone.

use super::file::{Member, upstream_of};
use crate::changelog;
use crate::config::{Branching, Config, PinCfg};
use crate::git::{self, Strictness};
use crate::state::{Phase, Pre, Project};
use crate::{pins, sh};
use anyhow::{Context, Result};
use std::path::Path;

/// A pin of a member.
#[derive(Debug, Clone, Default)]
pub struct Pin {
    pub name: String,
    /// The member it points at; None: a project outside the train.
    pub up: Option<usize>,
    pub repo: String,
    pub prefix: String,
    /// The tag it names.
    pub tag: String,
    /// The tag exists, and the pin names the commit the tag names now.
    pub current: bool,
    pub exists: bool,
    /// It records the commit too (`read.commit`).
    pub by_commit: bool,
    /// The tag it named in the member's last release, when that is another.
    pub was: Option<String>,
    pub update: String,
}

/// A member with a version of its own.
#[derive(Debug, Clone)]
pub struct Version {
    pub version: String,
    pub tag: String,
    pub phase: Phase,
    pub pre: Pre,
    /// Its CHANGELOG entry carries a date: `--rc` ran.
    pub dated: bool,
    /// An outdated pre-release: only what its pins write changed since.
    pub only_pins_changed: bool,
    pub last_final: Option<String>,
    /// Released: the files of its own that changed since. Nothing of them is
    /// in a version.
    pub late: Vec<String>,
    /// Released, in a repository with several products: how many files no
    /// product owns changed since.
    pub late_shared: usize,
    /// Empty: the commits since the last release, ReleaseIt's own left out.
    pub commits: usize,
    /// What keeps it from being released from this checkout.
    pub problems: Vec<String>,
    /// A dev branch of a later version on origin.
    pub newer_branch: Option<String>,
    /// Its build step is of a kind that is gone.
    pub unbuildable: Option<String>,
    pub dev: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub name: String,
    /// For `release -C`.
    pub dir: String,
    pub changelog: String,
    /// None: no release of its own.
    pub version: Option<Version>,
    pub pins: Vec<Pin>,
}

/// The facts of every member. Repositories are read at the same time, the
/// products of one repository one after the other: they fetch into it.
pub fn collect(members: &[Member]) -> Result<Vec<Facts>> {
    let mut repos: Vec<(String, Vec<usize>)> = Vec::new();
    for (i, m) in members.iter().enumerate() {
        let top = sh::capture("git", &["-C", sh::path_str(&m.root)?, "rev-parse", "--show-toplevel"])?;
        match repos.iter_mut().find(|(t, _)| *t == top) {
            Some((_, list)) => list.push(i),
            None => repos.push((top, vec![i])),
        }
    }
    let mut found: Vec<(usize, Facts)> = std::thread::scope(|s| {
        let threads: Vec<_> = repos
            .iter()
            .map(|(_, list)| {
                s.spawn(move || {
                    list.iter()
                        .map(|&i| Ok((i, of(members, &members[i]).with_context(|| format!("member {}", members[i].name))?)))
                        .collect::<Result<Vec<_>>>()
                })
            })
            .collect();
        threads.into_iter().map(|t| t.join().expect("reading a member")).collect::<Result<Vec<_>>>()
    })?
    .into_iter()
    .flatten()
    .collect();
    found.sort_by_key(|(i, _)| *i);
    Ok(found.into_iter().map(|(_, f)| f).collect())
}

fn of(members: &[Member], m: &Member) -> Result<Facts> {
    let version = m.project().map(|p| version(&p)).transpose()?;
    let base = version.as_ref().and_then(|v| v.last_final.clone());
    // Each asks its upstream's remote: at the same time.
    let pins = std::thread::scope(|s| {
        let threads: Vec<_> = m.pins.iter().map(|p| s.spawn(|| pin(members, m, p, base.as_deref()))).collect();
        threads.into_iter().map(|t| t.join().expect("reading a pin")).collect::<Result<_>>()
    })?;
    Ok(Facts {
        name: m.name.clone(),
        dir: m.root.display().to_string(),
        changelog: m.cfg.as_ref().map(|c| c.changelog.file.display().to_string()).unwrap_or_default(),
        version,
        pins,
    })
}

/// `last`: the member's last release.
fn pin(members: &[Member], m: &Member, p: &PinCfg, last: Option<&str>) -> Result<Pin> {
    let tag = pins::pinned(&m.root, p)?;
    let commit = pins::tag_commit(p, &tag)?;
    let was = last.and_then(|l| pins::pinned_at(&m.root, p, l)).filter(|w| *w != tag);
    Ok(Pin {
        name: p.name.clone(),
        up: upstream_of(members, p),
        repo: p.repo.clone(),
        prefix: p.tag_prefix.clone(),
        current: match &commit {
            Some(c) => pins::current_at(&m.root, p, &tag, c)?,
            None => false,
        },
        exists: commit.is_some(),
        by_commit: p.read.commit.is_some(),
        was,
        update: p.update.clone(),
        tag,
    })
}

fn version(p: &Project) -> Result<Version> {
    let version = p.version()?;
    let tag = p.tag(&version);
    let tags = p.remote_tags()?;
    let phase = p.phase(&tags)?;
    let last_final = p.last_final(&tags);
    if let Some(t) = &last_final {
        p.need_final_tag(t)?;
    }
    let pre = p.pre()?;
    let text = std::fs::read_to_string(p.root.join(&p.cfg.changelog.file)).unwrap_or_default();
    let released = phase == Phase::Released;
    let (late, late_shared) = if released { (p.changed_since(&tag)?, p.shared_since(&tag)?) } else { (vec![], 0) };
    Ok(Version {
        dated: phase != Phase::Empty && !changelog::is_open(&text, &version, &p.cfg.changelog.wip_marker),
        only_pins_changed: match &pre {
            Pre::Outdated(c) => p.files_since(c)?.is_some_and(|f| p.all_pin_files(&f).unwrap_or(false)),
            _ => false,
        },
        late,
        late_shared,
        commits: if phase == Phase::Empty { p.commits_since(last_final.as_deref())? } else { 0 },
        problems: checkout(p.root, p.cfg, phase)?,
        newer_branch: newer_branch(p, &version)?,
        unbuildable: p.cfg.unbuildable(),
        dev: p.cfg.branching == Branching::Dev,
        version,
        tag,
        phase,
        pre,
        last_final,
    })
}

/// What keeps the checkout from being released: changes, commits not pushed,
/// the wrong branch, a main the branch does not contain.
fn checkout(root: &Path, cfg: &Config, phase: Phase) -> Result<Vec<String>> {
    let r = sh::path_str(root)?;
    let top = sh::capture("git", &["-C", r, "rev-parse", "--show-toplevel"])?;
    let mut problems = git::checkout_problems(Path::new(&top), Strictness::Pushed)?;
    let branch = sh::capture("git", &["-C", r, "rev-parse", "--abbrev-ref", "HEAD"])?;
    let main = &cfg.main_branch;
    match cfg.branching {
        Branching::Dev if branch == *main => problems.push(format!("on '{main}', not on a development branch")),
        Branching::Trunk if !cfg.is_trunk_release_branch(&branch) && branch != "HEAD" => {
            problems.push(format!("on '{branch}', not on '{main}' or a maintenance branch"));
        }
        // Once released, main is ahead of the branch by the release's commit.
        Branching::Dev if phase == Phase::Open && branch != "HEAD" => {
            sh::capture("git", &["-C", r, "fetch", "-q", "origin", main])?;
            if !sh::succeeds("git", &["-C", r, "merge-base", "--is-ancestor", &format!("origin/{main}"), "HEAD"]) {
                problems.push(format!("{main} has commits that are not on '{branch}':  git merge origin/{main}"));
            }
        }
        _ => {}
    }
    Ok(problems)
}

/// The dev branch of the latest version after `version` on origin: the
/// checkout is behind the project.
fn newer_branch(p: &Project, version: &str) -> Result<Option<String>> {
    if p.cfg.branching != Branching::Dev {
        return Ok(None);
    }
    let Some((before, after)) = p.cfg.next.branch.split_once("{version}") else {
        return Ok(None);
    };
    let number = |v: &str| pins::version_of(&format!("v{v}"), "");
    let heads = sh::capture("git", &["-C", sh::path_str(p.root)?, "ls-remote", "--heads", "origin"])?;
    Ok(heads
        .lines()
        .filter_map(|l| l.split_once("refs/heads/").map(|(_, b)| b))
        .filter_map(|b| Some((number(b.strip_prefix(before)?.strip_suffix(after)?)?, b)))
        .filter(|(v, _)| number(version).is_some_and(|have| *v > have))
        .max()
        .map(|(_, b)| b.to_string()))
}
