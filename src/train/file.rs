//! The train file: its members, read from their repositories, their order and
//! the selection of some of them.

use super::plan::Selection;
use crate::config::{Config, PinCfg};
use crate::{git, sh};
use crate::state::Project;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "release-train.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrainFile {
    /// Names for sets of members, usable wherever a member name is
    /// (`--only`, `--skip`, `--pin-only`).
    #[serde(default)]
    groups: BTreeMap<String, Vec<String>>,
    members: Vec<MemberCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberCfg {
    name: String,
    /// Relative to the train file.
    path: PathBuf,
    /// false: no release of its own (a website): its pins only, from here;
    /// `run` shows its re-pins and leaves them to the member's own procedure.
    #[serde(default = "yes")]
    release: bool,
    /// The pins of a member without a release.yaml.
    #[serde(default)]
    pins: Vec<PinCfg>,
}

fn yes() -> bool {
    true
}

/// A member, read from its repository.
pub struct Member {
    pub(super) name: String,
    pub(super) root: PathBuf,
    /// Its repository's top.
    pub(super) top: String,
    /// `owner/repo` of its origin (or the URL of an origin elsewhere).
    pub(super) repo: String,
    /// None for a member without a release of its own.
    pub(super) cfg: Option<Config>,
    pub(super) pins: Vec<PinCfg>,
}

impl Member {
    /// `own_pins`: those of a member without a `cfg`, which has its own.
    pub(super) fn new(name: String, root: PathBuf, cfg: Option<Config>, own_pins: Vec<PinCfg>) -> Result<Member> {
        let url = git::capture_in(&root, &["remote", "get-url", "origin"])?;
        Ok(Member {
            name,
            top: git::toplevel(&root)?,
            repo: repo_of(&url).unwrap_or(url),
            pins: cfg.as_ref().map_or(own_pins, |c| c.pins.clone()),
            cfg,
            root,
        })
    }

    /// None for a member without a release of its own.
    pub(super) fn project(&self) -> Option<Project<'_>> {
        self.cfg.as_ref().map(|cfg| Project { root: &self.root, cfg })
    }
}

/// `owner/repo` of a GitHub remote URL.
fn repo_of(url: &str) -> Option<String> {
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

/// The train file for the project or directory `dir`: a release-train.yaml in
/// it or above it, up to the repository's top, or else the one `train:` of
/// the project's release.yaml names, which must list the project.
pub fn find(dir: &Path) -> Result<PathBuf> {
    find_if_any(dir)?.with_context(|| {
        format!(
            "no {FILE_NAME} here or above, up to the repository's top, and no `train:` in a release.yaml that names one.\n  \
             Give it with -f FILE."
        )
    })
}

/// `find`, or None when nothing says there is a train. A `train:` that leads
/// nowhere is an error all the same.
pub(super) fn find_if_any(dir: &Path) -> Result<Option<PathBuf>> {
    let up = up_to_top(dir)?;
    if let Some(d) = up.iter().find(|d| d.join(FILE_NAME).is_file()) {
        return Ok(Some(if *d == up[0] { dir.join(FILE_NAME) } else { d.join(FILE_NAME) }));
    }
    let project = project_in(&up);
    let named = match project {
        Some(p) => Config::load(p)?.train.map(|t| (p, t)),
        None => None,
    };
    let Some((project, train)) = named else {
        return Ok(None);
    };
    let file = std::fs::canonicalize(project.join(&train))
        .with_context(|| format!("{}: train: {} does not exist", project.join(crate::config::FILE_NAME).display(), train.display()))?;
    let base = file.parent().unwrap_or(Path::new("/"));
    let listed = read(&file)?.members.iter().any(|m| std::fs::canonicalize(base.join(&m.path)).is_ok_and(|p| p == *project));
    if !listed {
        bail!("{}: `train:` leads to {}, which does not list this project", project.join(crate::config::FILE_NAME).display(), file.display());
    }
    Ok(Some(file))
}

/// `dir` and the directories above it, up to its repository's top.
fn up_to_top(dir: &Path) -> Result<Vec<PathBuf>> {
    let here = std::fs::canonicalize(dir).with_context(|| format!("no directory {}", dir.display()))?;
    let top = sh::try_capture("git", &["-C", sh::path_str(&here)?, "rev-parse", "--show-toplevel"])
        .and_then(|t| std::fs::canonicalize(t).ok())
        .unwrap_or_else(|| here.clone());
    Ok(here.ancestors().take_while(|d| d.starts_with(&top)).map(Path::to_path_buf).collect())
}

/// The nearest of the directories `up` with a release.yaml.
fn project_in(up: &[PathBuf]) -> Option<&PathBuf> {
    up.iter().find(|d| d.join(crate::config::FILE_NAME).is_file())
}

fn read(file: &Path) -> Result<TrainFile> {
    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    serde_yaml_ng::from_str(&text).with_context(|| format!("invalid {}", file.display()))
}

/// Which members to work on, as given: names of members and groups.
#[derive(Debug, Default, Clone, clap::Args)]
pub struct Select {
    /// Start at this member (the ones before are taken as done).
    #[arg(long, value_name = "MEMBER")]
    pub from: Option<String>,
    /// Only these members (or groups).
    #[arg(long, value_name = "MEMBER", num_args = 1..)]
    pub only: Vec<String>,
    /// Leave these members (or groups) out.
    #[arg(long, value_name = "MEMBER", num_args = 1..)]
    pub skip: Vec<String>,
    /// Only re-pin these members (or groups): commit, push, release none of them.
    #[arg(long, value_name = "MEMBER", num_args = 1..)]
    pub pin_only: Vec<String>,
}

/// A train: its file, its members, and which of them to work on. Members are
/// named by their index.
pub struct Train {
    pub(super) file: PathBuf,
    pub(super) members: Vec<Member>,
    /// All of them, upstreams first.
    pub(super) order: Vec<usize>,
    picked: Vec<usize>,
    /// Those of them that only get a pin.
    pin_only: Vec<usize>,
    /// The product it is started in; None for the full train.
    start: Option<usize>,
}

impl Train {
    /// The full train: every member, wherever it is started.
    pub fn load(file: &Path) -> Result<Train> {
        Ok(Self::load_with_groups(file)?.0)
    }

    fn load_with_groups(file: &Path) -> Result<(Train, Groups)> {
        let (members, groups) = load_all(file)?;
        let order = order(&members)?;
        let train =
            Train { file: file.to_path_buf(), picked: order.clone(), order, pin_only: vec![], start: None, members };
        Ok((train, groups))
    }

    /// The train started in the product at or above `here`: it works on that
    /// one and what it is built on. Members that pin one of these only get the
    /// pin; the others are not in it. `sel` narrows that down.
    pub fn started_in(file: &Path, sel: &Select, here: &Path) -> Result<Train> {
        let (train, groups) = Self::load_with_groups(file)?;
        let members = &train.members;
        let Some(start) = started_in(members, here)? else {
            let list: Vec<String> = train
                .order
                .iter()
                .map(|&i| &members[i])
                .filter(|m| m.cfg.is_some())
                .map(|m| format!("  {:<14} {}", m.name, m.root.display()))
                .collect();
            bail!(
                "{} is in no product of the train {}. The train runs up to the product it is started in: start it in \
                 one of these directories, or with -C:\n{}",
                std::fs::canonicalize(here)?.display(),
                file.display(),
                list.join("\n")
            );
        };
        let work = built_on(members, &train.order, start);
        let pins_work = |i: usize| members[i].pins.iter().any(|p| upstream_of(members, p).is_some_and(|u| work.contains(&u)));
        let reached: Vec<usize> = train.order.iter().copied().filter(|&i| work.contains(&i) || pins_work(i)).collect();
        for name in sel.from.iter().chain(&sel.only).chain(&sel.pin_only) {
            let names = expand(std::slice::from_ref(name), members, &groups, file)?;
            if !reached.iter().any(|&i| names.contains(&members[i].name)) {
                bail!("a train started in {} does not reach {name}: start it there", members[start].name);
            }
        }
        let pin_only = expand(&sel.pin_only, members, &groups, file)?;
        let picked = select(members, &groups, file, &reached, sel)?;
        // From here on a member's index is its place in `reached`.
        let places = |wanted: &dyn Fn(usize) -> bool| (0..reached.len()).filter(|&k| wanted(reached[k])).collect::<Vec<_>>();
        Ok(Train {
            order: places(&|_| true),
            picked: places(&|i| picked.contains(&i)),
            pin_only: places(&|i| !work.contains(&i) || pin_only.contains(&members[i].name)),
            start: reached.iter().position(|&i| i == start),
            file: train.file,
            members: take(train.members, &reached),
        })
    }

    /// The picked members that are not only pinned: `--next` and `--local`
    /// have nothing to do for those.
    pub(super) fn worked_on(&self) -> Vec<usize> {
        self.picked.iter().copied().filter(|i| !self.pin_only.contains(i)).collect()
    }

    /// "Started in sde: works on cuasm, sde; only pins sdk".
    pub(super) fn print_reach(&self, pins: bool) {
        let names = |of: &[usize]| of.iter().map(|&i| self.members[i].name.as_str()).collect::<Vec<_>>().join(", ");
        let work = self.worked_on();
        let start = self.start.map_or("", |i| &self.members[i].name);
        let mut line = format!("Started in {start}: works on {}", if work.is_empty() { "nothing".into() } else { names(&work) });
        let pinned: Vec<usize> =
            self.picked.iter().copied().filter(|i| self.pin_only.contains(i) && self.members[*i].cfg.is_some()).collect();
        if pins && !pinned.is_empty() {
            line.push_str(&format!("; only pins {}", names(&pinned)));
        }
        println!("{line}");
    }

    pub(super) fn selection(&self) -> Selection<'_> {
        Selection { order: &self.order, picked: &self.picked, pin_only: &self.pin_only }
    }

    pub(super) fn print_file(&self) {
        println!("Train: {}", self.file.display());
    }

    /// Only the member at `root` and what it is built on, directly or through
    /// others, upstreams first; it is the last one. None when it is no member.
    pub(super) fn with_upstreams(self, root: &Path) -> Option<Vec<Member>> {
        let me = self.members.iter().position(|m| m.root == root)?;
        let wanted = built_on(&self.members, &self.order, me);
        Some(take(self.members, &wanted))
    }
}

/// The members `wanted`, in that order.
fn take(members: Vec<Member>, wanted: &[usize]) -> Vec<Member> {
    let mut members: Vec<Option<Member>> = members.into_iter().map(Some).collect();
    wanted.iter().filter_map(|&i| members[i].take()).collect()
}

type Groups = BTreeMap<String, Vec<String>>;

/// The product whose directory is `here` or above it; None in a project that
/// is no member, also one below a member's directory.
fn started_in(members: &[Member], here: &Path) -> Result<Option<usize>> {
    let up = up_to_top(here)?;
    let project = project_in(&up);
    Ok(members.iter().position(|m| m.cfg.is_some() && project == Some(&m.root)))
}

/// Member `i` and what it is built on, directly or through others, in train
/// order; `i` is the last one.
fn built_on(members: &[Member], order: &[usize], i: usize) -> Vec<usize> {
    let mut wanted = vec![i];
    for &j in order.iter().rev() {
        if wanted.contains(&j) {
            wanted.extend(members[j].pins.iter().filter_map(|p| upstream_of(members, p)));
        }
    }
    order.iter().copied().filter(|j| wanted.contains(j)).collect()
}

/// The members and the groups, each checked to name members only.
fn load_all(file: &Path) -> Result<(Vec<Member>, Groups)> {
    let train = read(file)?;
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
        let top = git::toplevel(&dir)
            .with_context(|| format!("member {}: {} is not in a git repository", m.name, dir.display()))?;
        let has_cfg = dir.join(crate::config::FILE_NAME).is_file();
        let root = if has_cfg {
            std::fs::canonicalize(&dir)?
        } else {
            PathBuf::from(top)
        };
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
        members.push(Member::new(m.name, root, cfg, m.pins)?);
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
fn expand(names: &[String], members: &[Member], groups: &Groups, file: &Path) -> Result<Vec<String>> {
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
        m.cfg.as_ref().is_some_and(|c| c.tag_prefix == pin.tag_prefix)
            && (m.repo.eq_ignore_ascii_case(&pin.repo)
                || pin.remote.as_deref() == Some(m.repo.as_str()))
    })
}

/// The members in the order of their pins (upstreams first), keeping the
/// file's order among independent ones.
fn order(members: &[Member]) -> Result<Vec<usize>> {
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

/// The members `sel` works on, in train order: from `from` on, `only` (if
/// given) and not `skip`.
fn select(members: &[Member], groups: &Groups, file: &Path, order: &[usize], sel: &Select) -> Result<Vec<usize>> {
    let only = expand(&sel.only, members, groups, file)?;
    let skip = expand(&sel.skip, members, groups, file)?;
    let start = match &sel.from {
        Some(f) => order
            .iter()
            .position(|&i| members[i].name == *f)
            .with_context(|| format!("no member `{f}` in {}", file.display()))?,
        None => 0,
    };
    Ok(order[start..]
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
