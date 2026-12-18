//! What the train has to know about its members, read from their checkouts,
//! origin and GitHub. `plan` decides from these facts alone.

use super::file::{Member, upstream_of};
use crate::changelog;
use crate::config::{Branching, Config, PinCfg};
use crate::git::{self, Checkout, Strictness};
use crate::pins;
use crate::simplified;
use crate::state::{Phase, Pre, Project};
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
    /// The `-pre` tag it names was re-cut since: not at the commit it records.
    pub moved: bool,
    /// It records the commit too (`read.commit`).
    pub by_commit: bool,
    /// The tag it named in the member's last release, when that is another.
    pub was: Option<String>,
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
    /// Why its repository's tag `simplified` is not current (`simplified::problem`).
    pub unsimplified: Option<String>,
    /// Its own files that are changed and not committed.
    pub dirty: Vec<String>,
    /// Its own files that commits on origin change and the checkout lacks.
    pub incoming: Vec<String>,
    /// The branch is none a release is made from.
    pub wrong_branch: Option<String>,
    /// The version the branch's name stands for (`next.branch`).
    pub branch_version: Option<String>,
}

impl Version {
    /// The tag of its pre-releases.
    pub fn pre_tag(&self) -> String {
        pins::pre_tag(&self.tag)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub name: String,
    /// Its whole repository's checkout.
    pub git: Checkout,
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
    let mut repos: Vec<(&str, Vec<usize>)> = Vec::new();
    for (i, m) in members.iter().enumerate() {
        match repos.iter_mut().find(|(t, _)| *t == m.top) {
            Some((_, list)) => list.push(i),
            None => repos.push((&m.top, vec![i])),
        }
    }
    let mut found: Vec<(usize, Facts)> = std::thread::scope(|s| {
        let threads: Vec<_> = repos
            .iter()
            .map(|(top, list)| {
                s.spawn(move || {
                    let member = |i: usize| format!("member {}", members[i].name);
                    let git = git::checkout(Path::new(top), Strictness::Pushed).with_context(|| member(list[0]))?;
                    list.iter()
                        .map(|&i| Ok((i, of(members, &members[i], &git).with_context(|| member(i))?)))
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

fn of(members: &[Member], m: &Member, git: &Checkout) -> Result<Facts> {
    let version = m.project().map(|p| version(&p, git)).transpose()?;
    let base = version.as_ref().and_then(|v| v.last_final.clone());
    let pins = pins::each(&m.pins, |p| pin(members, m, p, base.as_deref())).into_iter().collect::<Result<_>>()?;
    Ok(Facts {
        name: m.name.clone(),
        git: git.clone(),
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
        moved: pins::moved(&m.root, p, &tag, commit.as_deref())?,
        by_commit: p.read.commit.is_some(),
        was,
        tag,
    })
}

fn version(p: &Project, git: &Checkout) -> Result<Version> {
    let version = p.version()?;
    let tag = p.tag(&version);
    let tags = p.remote_tags()?;
    let phase = p.phase(&tags)?;
    let last_final = p.last_final(&tags);
    if let Some(t) = &last_final {
        p.need_final_tag(t)?;
    }
    let pre = p.pre(&tags)?;
    let text = std::fs::read_to_string(p.root.join(&p.cfg.changelog.file)).unwrap_or_default();
    let released = phase == Phase::Released;
    let (late, late_shared) = if released { (p.changed_since(&tag)?, p.shared_since(&tag)?) } else { (vec![], 0) };
    let mut dirty = p.own_dirty(&git.dirty)?;
    let mut incoming = if git.behind > 0 { p.incoming()? } else { vec![] };
    if released {
        // As with `late`: shared files are no reason for a next version.
        (dirty, incoming) = (p.in_own_dir(dirty)?, p.in_own_dir(incoming)?);
    }
    let only_pins_changed = match &pre {
        Pre::Outdated(Some(files)) => p.all_pin_files(files).unwrap_or(false),
        _ => false,
    };
    let wrong_branch = wrong_branch(p.cfg, git);
    Ok(Version {
        dated: phase != Phase::Empty && !changelog::is_open(&text, &version, &p.cfg.changelog.wip_marker),
        only_pins_changed,
        dirty,
        incoming,
        branch_version: git.branch.as_deref().and_then(|b| branch_version(p.cfg, b)).map(String::from),
        late,
        late_shared,
        commits: if phase == Phase::Empty { p.commits_since(last_final.as_deref())? } else { 0 },
        problems: checkout(p, git, phase, wrong_branch.as_deref())?,
        wrong_branch,
        newer_branch: newer_branch(p, &version)?,
        unbuildable: p.cfg.unbuildable(),
        dev: p.cfg.branching == Branching::Dev,
        unsimplified: simplified::problem(p.root)?,
        version,
        tag,
        phase,
        pre,
        last_final,
    })
}

/// What keeps the checkout from being released: changes, commits not pushed,
/// the wrong branch, a main the branch does not contain.
fn checkout(p: &Project, git: &Checkout, phase: Phase, wrong_branch: Option<&str>) -> Result<Vec<String>> {
    let mut problems = git.problems(Strictness::Pushed);
    problems.extend(wrong_branch.map(String::from));
    // Once released, main is ahead of the branch by the release's commit.
    if let Some(branch) = &git.branch
        && wrong_branch.is_none()
        && p.cfg.branching == Branching::Dev
        && phase == Phase::Open
    {
        let main = &p.cfg.main_branch;
        if !git::contains_main(p.root, main)? {
            problems.push(format!("{main} has commits that are not on '{branch}':  git merge origin/{main}"));
        }
    }
    Ok(problems)
}

/// Why no release is made from the branch that is checked out.
fn wrong_branch(cfg: &Config, git: &Checkout) -> Option<String> {
    let (branch, main) = (git.branch.as_ref()?, &cfg.main_branch);
    (!cfg.releases_from(branch)).then(|| match cfg.branching {
        Branching::Dev => format!("on '{main}', not on a development branch"),
        Branching::Trunk => format!("on '{branch}', not on '{main}' or a maintenance branch"),
    })
}

/// The version the name of a dev branch stands for: "1.1.0" of "dev-1.1.0".
fn branch_version<'b>(cfg: &Config, branch: &'b str) -> Option<&'b str> {
    if cfg.branching != Branching::Dev {
        return None;
    }
    let (before, after) = cfg.next.branch.split_once("{version}")?;
    let v = branch.strip_prefix(before)?.strip_suffix(after)?;
    number(v).map(|_| v)
}

fn number(version: &str) -> Option<Vec<u64>> {
    pins::version_of(&format!("v{version}"), "")
}

/// The dev branch of the latest version after `version` on origin: the
/// checkout is behind the project.
fn newer_branch(p: &Project, version: &str) -> Result<Option<String>> {
    if p.cfg.branching != Branching::Dev {
        return Ok(None);
    }
    let heads = git::capture_in(p.root, &["ls-remote", "--heads", "origin"])?;
    Ok(heads
        .lines()
        .filter_map(|l| l.split_once("refs/heads/").map(|(_, b)| b))
        .filter_map(|b| Some((number(branch_version(p.cfg, b)?)?, b)))
        .filter(|(v, _)| number(version).is_some_and(|have| *v > have))
        .max()
        .map(|(_, b)| b.to_string()))
}
