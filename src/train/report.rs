//! `release status` and `release train status`: how products stand, whether
//! what they are built on holds them up, and whether their version and branch
//! are right. Decided from the facts alone; the train's part asks the same
//! `plan` that `release train` starts from. Changes nothing.

use super::facts::{self, Facts, Pin, Version};
use super::file::{Member, Select, Train, find_if_any, repo_of};
use super::plan::{Mode, Plan, Selection, newer, number, plan};
use crate::config::Config;
use crate::git::Strictness;
use crate::pins::{self, is_pre};
use crate::state::{Phase, Pre};
use crate::{gh, sh};
use anyhow::Result;
use std::collections::HashMap;
use std::path::Path;

/// `release status`: the project at `root`, with what it is built on as far as
/// the train file knows it. Whether it is in order.
pub fn status_one(root: &Path) -> Result<bool> {
    gh::require_login()?;
    let here = std::fs::canonicalize(root)?;
    let train = find_if_any(&here)?.map(|f| Train::load(&f, &Select::default())).transpose()?;
    let members = match train.and_then(|t| t.with_upstreams(&here)) {
        Some(members) => members,
        None => {
            let cfg = Config::load(&here)?;
            let url = sh::capture("git", &["-C", sh::path_str(&here)?, "remote", "get-url", "origin"])?;
            vec![Member {
                name: cfg.name.clone(),
                root: here,
                repo: repo_of(&url).unwrap_or(url),
                tag_prefix: cfg.tag_prefix.clone(),
                pins: cfg.pins.clone(),
                cfg: Some(cfg),
            }]
        }
    };
    let facts = facts::collect(&members)?;
    let report = Report { facts: &facts, outside: outside(&members, &facts)? };
    let me = facts.len() - 1;
    println!("{}", report.product(me));
    Ok(report.in_order(me))
}

/// `release train status`: the train, then every member. Whether the train
/// could start and every member is in order.
pub fn status(train: &Train) -> Result<bool> {
    gh::require_login()?;
    train.print_file();
    let facts = facts::collect(&train.members)?;
    let report = Report { facts: &facts, outside: outside(&train.members, &facts)? };
    let plan = plan(&facts, Mode::Pre, &Selection { order: &train.order, picked: &train.order, pin_only: &[] });
    let (ok, text) = report.train(&train.order, &plan);
    println!("{text}");
    for &i in &train.order {
        println!("\n{}", report.product(i));
    }
    Ok(ok)
}

/// The pins to projects whose checkouts are not known, by member and pin, as
/// GitHub has their releases.
type Outside = HashMap<(usize, usize), pins::Status>;

fn outside(members: &[Member], facts: &[Facts]) -> Result<Outside> {
    std::thread::scope(|s| {
        let mut threads = Vec::new();
        for (i, (m, f)) in members.iter().zip(facts).enumerate() {
            for (k, cfg) in m.pins.iter().enumerate().filter(|(k, _)| f.pins[*k].up.is_none()) {
                threads.push(((i, k), s.spawn(|| pins::status(&m.root, cfg))));
            }
        }
        threads.into_iter().map(|(at, t)| Ok((at, t.join().expect("reading a pin")?))).collect()
    })
}

/// The state of a product's version against what GitHub has of it.
#[derive(Debug, PartialEq, Eq)]
enum State {
    Interrupted,
    /// Changes that are in no (pre-)release, and which.
    OutOfSync(Vec<String>),
    Released,
    Finished,
    Unfinished,
    NoPre,
    Empty,
}

/// What a pin asks for before its product can be released.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Ok,
    /// The upstream has work to do first, and why.
    Waits(Need, String),
    /// Pinned to the upstream's current pre-release: this is to be released.
    Release(String),
    /// This tag is newer than the pin.
    Repin(String),
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    PreRelease,
    NextVersion,
    Finish,
}

impl Need {
    fn first(self) -> &'static str {
        match self {
            Need::PreRelease => "needs a pre-release first",
            Need::NextVersion => "needs its next version and a pre-release of it first",
            Need::Finish => "needs its interrupted release finished first",
        }
    }

    fn todo(self) -> &'static str {
        match self {
            Need::PreRelease => "pre-release it first",
            Need::NextVersion => "start its next version and pre-release that first",
            Need::Finish => "finish its release first",
        }
    }
}

struct Report<'a> {
    facts: &'a [Facts],
    outside: Outside,
}

impl Report<'_> {
    /// What keeps member `i` from offering its downstreams something to pin
    /// that has all of its work, and that of its own upstreams.
    fn needs(&self, i: usize) -> Option<(Need, String)> {
        let v = self.facts[i].version.as_ref()?;
        let need = if v.phase == Phase::Released { Need::NextVersion } else { Need::PreRelease };
        match state(v) {
            State::Interrupted => return Some((Need::Finish, format!("the release of {} was interrupted", v.version))),
            State::OutOfSync(causes) => return Some((need, causes.join(", "))),
            State::Unfinished => return Some((need, format!("the build of {}-pre is not finished", v.tag))),
            State::NoPre => return Some((need, format!("{} has no pre-release yet", v.version))),
            State::Released | State::Finished | State::Empty => {}
        }
        let why: Vec<String> = (0..self.facts[i].pins.len()).filter_map(|k| self.unsettled(i, k)).collect();
        (!why.is_empty()).then(|| (need, why.join(", ")))
    }

    /// Why pin `k` of member `i` will change; None when it can stay.
    fn unsettled(&self, i: usize, k: usize) -> Option<String> {
        let name = self.upstream_name(i, k);
        match self.verdict(i, k) {
            Verdict::Ok | Verdict::Release(_) => None,
            Verdict::Waits(..) => Some(format!("waits for {name}")),
            Verdict::Repin(t) => Some(format!("not pinned to {name} {t} yet")),
            Verdict::Gone => Some(format!("its pin {} names a tag that is gone", self.facts[i].pins[k].name)),
        }
    }

    fn upstream_name(&self, i: usize, k: usize) -> &str {
        let pin = &self.facts[i].pins[k];
        pin.up.map_or(&pin.name, |u| &self.facts[u].name)
    }

    fn verdict(&self, i: usize, k: usize) -> Verdict {
        let pin = &self.facts[i].pins[k];
        let Some(up) = pin.up else {
            return self.outside.get(&(i, k)).map_or(Verdict::Ok, |s| by_releases(pin, s));
        };
        let Some(u) = &self.facts[up].version else { return Verdict::Ok };
        let offered = if self.facts[i].version.is_none() {
            // A website shows releases only.
            u.last_final.clone()
        } else {
            if let Some((need, why)) = self.needs(up) {
                return Verdict::Waits(need, why);
            }
            if u.phase == Phase::Open { Some(format!("{}-pre", u.tag)) } else { u.last_final.clone() }
        };
        match offered {
            Some(t) if newer(pin, &t) => Verdict::Repin(t),
            _ if !pin.exists => Verdict::Gone,
            _ if is_pre(&pin.tag) => Verdict::Release(format!("{} {}", self.facts[up].name, number(&pin.tag, &pin.prefix))),
            _ => Verdict::Ok,
        }
    }

    /// The lines on member `i`'s pins, and one on whether it can go alone.
    fn upstreams(&self, i: usize) -> Vec<String> {
        let f = &self.facts[i];
        let mut lines = Vec::new();
        let (mut waits, mut waits_release, mut repins, mut gone) = (vec![], vec![], vec![], vec![]);
        for (k, pin) in f.pins.iter().enumerate() {
            let name = self.upstream_name(i, k);
            let known = match pin.up {
                Some(_) if name != pin.name => format!(" ({name})"),
                Some(_) => String::new(),
                None => format!(" ({}, by its GitHub releases)", pin.repo),
            };
            let says = match self.verdict(i, k) {
                Verdict::Ok => "ok".to_string(),
                Verdict::Waits(need, why) => {
                    waits.push(format!("{name}: {}", need.todo()));
                    format!("{} ({why})", need.first())
                }
                Verdict::Release(what) => {
                    waits_release.push(what);
                    "pre-release is current; needs its release first for a release here".into()
                }
                Verdict::Repin(t) => {
                    repins.push(&pin.name);
                    if is_pre(&t) {
                        waits_release.push(format!("{name} {}", number(&t, &pin.prefix)));
                    }
                    if f.version.is_some() { format!("re-pin: release pin {} {t}", pin.name) } else { format!("{t} is newer") }
                }
                Verdict::Gone => {
                    gone.push(&pin.name);
                    "NOT OK: no such tag (any more)".into()
                }
            };
            lines.push(format!("{} {}{known}: {says}", pin.name, pin.tag));
        }
        let Some(v) = &f.version else { return lines };
        lines.push(if !gone.is_empty() {
            "cannot be released: a pin names a tag that is gone".into()
        } else if !waits.is_empty() {
            format!("waits for {}", waits.join("; "))
        } else if v.phase == Phase::Released && !repins.is_empty() {
            "has something new to take: release --next, then re-pin".into()
        } else {
            let once = if repins.is_empty() { "" } else { ", once re-pinned" };
            if !waits_release.is_empty() {
                format!("can be pre-released on its own{once}; its release waits for {}", waits_release.join(", "))
            } else if v.phase != Phase::Open {
                format!("no upstream holds it up{once}")
            } else {
                format!("can be released on its own{once}")
            }
        });
        lines
    }

    fn gone(&self, i: usize) -> bool {
        (0..self.facts[i].pins.len()).any(|k| self.verdict(i, k) == Verdict::Gone)
    }

    /// Whether `release` alone would start on member `i`. Waiting for an
    /// upstream is no error.
    fn in_order(&self, i: usize) -> bool {
        let stopped = self.facts[i].version.as_ref().is_some_and(|v| {
            let builds = v.phase == Phase::Open && !matches!(v.pre, Pre::Finished(_));
            !next(v, self.facts[i].git.branch.as_deref()).0 || (builds && (!v.problems.is_empty() || v.unbuildable.is_some()))
        });
        !stopped && !self.gone(i)
    }

    /// Everything on member `i`.
    fn product(&self, i: usize) -> String {
        let f = &self.facts[i];
        let version = f.version.as_ref().map(|v| format!(" {}", v.version)).unwrap_or_default();
        let mut out = format!("{}{version}  ({})", f.name, f.dir);
        let mut add = |what: &str, lines: &[String]| {
            for (n, l) in lines.iter().enumerate() {
                out.push_str(&format!("\n  {:<9} {l}", if n == 0 { what } else { "" }));
            }
        };
        let problems = f.version.as_ref().map_or_else(|| f.git.problems(Strictness::Pushed), |v| v.problems.clone());
        add("git", &if problems.is_empty() { vec!["clean, pushed".to_string()] } else { problems });
        match &f.version {
            Some(v) => {
                let mut lines = vec![describe(v)];
                if v.late_shared > 0 {
                    lines.push(format!("{} shared file(s) outside its directory changed since {}", v.late_shared, v.tag));
                }
                lines.extend(v.unbuildable.iter().map(|why| format!("NOT OK: {why}")));
                add("release", &lines);
            }
            None => add("release", &["none of its own".to_string()]),
        }
        add("upstream", &self.upstreams(i));
        if let Some(v) = &f.version {
            let (ok, text) = next(v, f.git.branch.as_deref());
            add("next", &[format!("{}: {text}", if ok { "ok" } else { "NOT OK" })]);
        }
        out
    }

    /// Whether the train is in order, and the lines that say so.
    fn train(&self, order: &[usize], plan: &Plan) -> (bool, String) {
        let mut problems = plan.problems.clone();
        for &i in order {
            let f = &self.facts[i];
            let named = |list: &[String]| list.iter().any(|p| p.starts_with(&format!("{}: ", f.name)));
            if let Some(v) = &f.version
                && let (false, why) = next(v, f.git.branch.as_deref())
                && !named(&plan.problems)
            {
                problems.push(format!("{}: {why}", f.name));
            }
            if self.gone(i) {
                problems.push(format!("{}: a pin names a tag that is gone", f.name));
            }
        }
        let ok = problems.is_empty();
        let mut out = if !ok {
            let what = if plan.problems.is_empty() { "" } else { " `release train` would not start:" };
            format!("Train NOT OK:{what}\n{}", problems.iter().map(|p| format!("  {p}")).collect::<Vec<_>>().join("\n"))
        } else if plan.steps.is_empty() {
            "Train ok: nothing to pre-release.".to_string()
        } else {
            "Train ok: `release train` can start.".to_string()
        };
        out.push('\n');
        let versions = || order.iter().filter_map(|&i| self.facts[i].version.as_ref());
        let behind: Vec<String> =
            order.iter().filter_map(|&i| Some(format!("{} ({})", self.facts[i].name, self.needs(i)?.1))).collect();
        let open: Vec<&Version> = versions().filter(|v| v.phase == Phase::Open).collect();
        out.push_str(&if !behind.is_empty() {
            format!("Not fully released or pre-released: {}.", behind.join("; "))
        } else if open.is_empty() {
            let started: Vec<&str> =
                order.iter().filter(|&&i| self.facts[i].version.as_ref().is_some_and(|v| v.phase == Phase::Empty)).map(|&i| self.facts[i].name.as_str()).collect();
            if started.is_empty() { "Fully released.".into() } else { format!("Fully released; next version started, nothing in it yet: {}.", started.join(", ")) }
        } else {
            let what = if open.iter().all(|v| v.dated) { "release candidates" } else { "pre-releases" };
            if open.len() == versions().count() {
                format!("Fully pre-released: all are {what}.")
            } else {
                format!("Fully pre-released: {} {what}, the others are released.", open.len())
            }
        });
        (ok, out)
    }
}

/// A pin to a project whose checkout is not known.
fn by_releases(pin: &Pin, s: &pins::Status) -> Verdict {
    match &s.upstream.final_tag {
        Some(t) if newer(pin, t) => Verdict::Repin(t.clone()),
        _ if !s.exists => Verdict::Gone,
        _ if s.moved => Verdict::Repin(pin.tag.clone()),
        _ if is_pre(&pin.tag) => Verdict::Release(format!("{} {}", pin.name, number(&pin.tag, &pin.prefix))),
        _ => Verdict::Ok,
    }
}

fn files(n: usize) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

fn state(v: &Version) -> State {
    if v.phase == Phase::Promoting {
        return State::Interrupted;
    }
    let mut causes = Vec::new();
    if !v.late.is_empty() {
        causes.push(format!("{} changed since {}", files(v.late.len()), v.tag));
    }
    if v.phase == Phase::Open && matches!(v.pre, Pre::Outdated(_)) {
        let what = v.since_pre.as_ref().filter(|f| !f.is_empty()).map_or("changed".into(), |f| format!("{} changed", files(f.len())));
        causes.push(format!("{what} since {}-pre", v.tag));
    }
    if !v.dirty.is_empty() {
        causes.push(format!("{} not committed", files(v.dirty.len())));
    }
    if !v.incoming.is_empty() {
        causes.push(format!("{} changed on origin, not pulled", files(v.incoming.len())));
    }
    if !causes.is_empty() {
        return State::OutOfSync(causes);
    }
    match (v.phase, &v.pre) {
        (Phase::Released, _) => State::Released,
        (Phase::Empty, _) => State::Empty,
        (_, Pre::Finished(_)) => State::Finished,
        (_, Pre::None) => State::NoPre,
        _ => State::Unfinished,
    }
}

/// One line on the release state.
fn describe(v: &Version) -> String {
    let pre = format!("{} {}-pre", if v.dated { "release candidate" } else { "pre-release" }, v.tag);
    let last = v.last_final.as_ref().map_or("no release yet".to_string(), |t| format!("last release {t}"));
    match state(v) {
        State::Interrupted => format!("the release of {} was interrupted: release --release finishes it", v.version),
        State::OutOfSync(causes) => {
            let on_github = match (v.phase, &v.pre) {
                (Phase::Released, _) => format!("released {}", v.tag),
                (Phase::Open, Pre::Unfinished(_)) => format!("{pre}, its build not finished"),
                (Phase::Open, Pre::Outdated(_) | Pre::Finished(_)) => pre,
                _ => last,
            };
            format!("not in sync: {} (on GitHub: {on_github})", causes.join(", "))
        }
        State::Released => format!("released {}", v.tag),
        State::Finished => format!("{pre} is current"),
        State::Unfinished => format!("the build of {pre} is not finished"),
        State::NoPre => format!("not released, no pre-release yet ({last})"),
        State::Empty if v.commits > 0 => format!("no release notes yet, but {} commit(s) ({last})", v.commits),
        State::Empty => format!("nothing in it yet ({last})"),
    }
}

/// Whether the version number and the branch are right for what is checked
/// out: released and untouched since, or a version under way on its branch.
fn next(v: &Version, branch: Option<&str>) -> (bool, String) {
    let n = &v.version;
    let on = branch.map_or("a detached HEAD".to_string(), |b| format!("'{b}'"));
    if v.phase == Phase::Promoting {
        return (false, format!("the release of {n} was interrupted; finish it first: release --release"));
    }
    if let Some(b) = &v.newer_branch {
        return (false, format!("{n} is checked out, but origin has {b} already: git checkout {b}"));
    }
    if let Some(b) = v.branch_version.as_ref().filter(|b| *b != n) {
        return (false, format!("the branch {on} is for {b}, but the version is {n}"));
    }
    if v.phase == Phase::Released {
        let mut changed: Vec<&String> = v.late.iter().chain(&v.dirty).chain(&v.incoming).collect();
        changed.sort();
        changed.dedup();
        if !changed.is_empty() {
            return (false, format!("{n} is released, but {} changed since on {on}: release --next", files(changed.len())));
        }
        return (true, format!("{n} is released, its next version is not started"));
    }
    if branch.is_none() {
        return (false, format!("{n} is in progress, but {on} is checked out"));
    }
    if let Some(why) = &v.wrong_branch {
        return (false, format!("{n} is in progress, but {why}"));
    }
    (true, format!("{n} is in progress on {on}"))
}

#[cfg(test)]
mod tests {
    use super::super::plan::tests::{candidates, chain, on, v, version};
    use super::*;
    use crate::pins::{Status, Upstream};

    fn report(facts: &[Facts]) -> Report<'_> {
        Report { facts, outside: Outside::new() }
    }

    fn train(facts: &[Facts]) -> (bool, String) {
        let order: Vec<usize> = (0..facts.len()).collect();
        let plan = plan(facts, Mode::Pre, &Selection { order: &order, picked: &order, pin_only: &[] });
        report(facts).train(&order, &plan)
    }

    fn some(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("f{i}")).collect()
    }

    #[test]
    fn release_states() {
        let open = |pre| Version { pre, ..version("1.1.0", Phase::Open) };
        let c = || "c".to_string();
        for (v, says) in [
            (version("1.0.0", Phase::Promoting), "the release of 1.0.0 was interrupted"),
            (version("1.0.0", Phase::Released), "released v1.0.0"),
            (Version { late: some(2), ..version("1.0.0", Phase::Released) }, "not in sync: 2 files changed since v1.0.0 (on GitHub: released v1.0.0)"),
            (version("1.1.0", Phase::Empty), "nothing in it yet (last release v1.0.0)"),
            (Version { commits: 2, ..version("1.1.0", Phase::Empty) }, "no release notes yet, but 2 commit(s)"),
            (open(Pre::None), "not released, no pre-release yet (last release v1.0.0)"),
            (open(Pre::Unfinished(c())), "the build of pre-release v1.1.0-pre is not finished"),
            (open(Pre::Finished(c())), "pre-release v1.1.0-pre is current"),
            (Version { dated: true, ..open(Pre::Finished(c())) }, "release candidate v1.1.0-pre is current"),
            (open(Pre::Outdated(c())), "not in sync: changed since v1.1.0-pre (on GitHub: pre-release v1.1.0-pre)"),
            (
                Version { since_pre: Some(some(3)), dirty: some(1), incoming: some(1), ..open(Pre::Outdated(c())) },
                "not in sync: 3 files changed since v1.1.0-pre, 1 file not committed, 1 file changed on origin, not pulled",
            ),
            (Version { dirty: some(1), ..open(Pre::Finished(c())) }, "not in sync: 1 file not committed (on GitHub: pre-release"),
            (Version { dirty: some(1), ..open(Pre::None) }, "(on GitHub: last release v1.0.0)"),
        ] {
            assert!(describe(&v).starts_with(says) || describe(&v).ends_with(says), "{} / {says}", describe(&v));
        }
    }

    #[test]
    fn version_and_branch() {
        let released = || version("1.0.0", Phase::Released);
        let open = || version("1.1.0", Phase::Open);
        for (v, ok, says) in [
            (released(), true, "1.0.0 is released, its next version is not started"),
            (open(), true, "1.1.0 is in progress on 'dev'"),
            (version("1.1.0", Phase::Empty), true, "1.1.0 is in progress"),
            (Version { late: some(2), dirty: some(3), ..released() }, false, "1.0.0 is released, but 3 files changed since on 'dev': release --next"),
            (Version { dirty: some(1), ..released() }, false, "1 file changed since"),
            // Released, main is as good a place to start the next one.
            (Version { wrong_branch: Some("on 'main'".into()), ..released() }, true, "is released"),
            (Version { wrong_branch: Some("on 'main'".into()), ..open() }, false, "but on 'main'"),
            (Version { newer_branch: Some("dev-1.1.0".into()), ..released() }, false, "git checkout dev-1.1.0"),
            (Version { branch_version: Some("1.2.0".into()), ..open() }, false, "is for 1.2.0, but the version is 1.1.0"),
            (Version { branch_version: Some("1.1.0".into()), ..open() }, true, "in progress"),
            (version("1.0.0", Phase::Promoting), false, "finish it first"),
        ] {
            let (is, text) = next(&v, Some("dev"));
            assert!(is == ok && text.contains(says), "{is} {text} / {says}");
        }
        assert!(!next(&open(), None).0);
    }

    #[test]
    fn upstreams_hold_up_or_not() {
        use Phase::{Empty, Open, Released};
        let last = |f: &[Facts], i| report(f).upstreams(i).pop().unwrap();
        // Nothing above it, or only releases.
        let mut f = chain([Released, Empty, Open]);
        assert_eq!(last(&f, 0), "no upstream holds it up");
        assert_eq!(report(&f).upstreams(2), ["p1 v1.0.0 (sde): ok", "can be released on its own"]);
        // Work in cuasm reaches emu through sde.
        v(&mut f, 0).late = some(1);
        assert_eq!(last(&f, 1), "waits for cuasm: start its next version and pre-release that first");
        assert_eq!(report(&f).verdict(2, 0), Verdict::Waits(Need::PreRelease, "waits for cuasm".into()));
        // An upstream that was not pre-released.
        let f = chain([Open, Open, Open]);
        assert_eq!(last(&f, 1), "waits for cuasm: pre-release it first");
        // On the current pre-releases.
        let mut f = candidates();
        assert_eq!(last(&f, 1), "can be pre-released on its own; its release waits for cuasm 1.1.0");
        // Re-cut, then released.
        f[1].pins[0].current = false;
        assert_eq!(report(&f).verdict(1, 0), Verdict::Repin("v1.1.0-pre".into()));
        (v(&mut f, 0).phase, v(&mut f, 0).last_final) = (Released, Some("v1.1.0".into()));
        (f[1].pins[0].current, f[1].pins[0].exists) = (false, false);
        assert_eq!(last(&f, 1), "can be released on its own, once re-pinned");
        v(&mut f, 1).phase = Released;
        assert_eq!(last(&f, 1), "has something new to take: release --next, then re-pin");
        // A tag that is gone, with nothing newer.
        let mut f = chain([Released, Open, Open]);
        f[1].pins[0].exists = false;
        assert!(report(&f).gone(1) && !report(&f).in_order(1));
        // A website takes releases only.
        let mut f = candidates();
        f.push(Facts { name: "site".into(), pins: vec![on(2, "v1.0.0")], ..Facts::default() });
        assert_eq!(report(&f).upstreams(3), ["p2 v1.0.0 (emu): ok"]);
    }

    #[test]
    fn upstreams_known_by_their_releases_only() {
        let pin = |tag: &str| Pin { name: "x".into(), repo: "me/x".into(), tag: tag.into(), exists: true, ..Pin::default() };
        let s = |exists, moved| Status {
            name: "x".into(),
            pinned: String::new(),
            upstream: Upstream { final_tag: Some("v1.0.0".into()), pre_tag: None },
            exists,
            moved,
        };
        assert_eq!(by_releases(&pin("v1.0.0"), &s(true, false)), Verdict::Ok);
        assert_eq!(by_releases(&pin("v0.9.0"), &s(true, false)), Verdict::Repin("v1.0.0".into()));
        assert_eq!(by_releases(&pin("v1.0.0-pre"), &s(false, false)), Verdict::Repin("v1.0.0".into()));
        assert_eq!(by_releases(&pin("v1.1.0-pre"), &s(true, false)), Verdict::Release("x 1.1.0".into()));
        assert_eq!(by_releases(&pin("v1.1.0-pre"), &s(true, true)), Verdict::Repin("v1.1.0-pre".into()));
        assert_eq!(by_releases(&pin("v1.1.0"), &s(false, false)), Verdict::Gone);
    }

    #[test]
    fn the_whole_train() {
        use Phase::{Open, Released};
        assert_eq!(train(&chain([Released; 3])), (true, "Train ok: nothing to pre-release.\nFully released.".into()));
        let mut f = candidates();
        assert!(train(&f).1.ends_with("Fully pre-released: all are release candidates."), "{:?}", train(&f));
        v(&mut f, 2).dated = false;
        assert!(train(&f).1.ends_with("Fully pre-released: all are pre-releases."));
        let (ok, text) = train(&chain([Open; 3]));
        assert!(ok && text.contains("can start") && text.contains("cuasm (1.1.0 has no pre-release yet); sde ("), "{text}");
        // The planner's problems, and what only the version check sees.
        v(&mut f, 0).phase = Phase::Promoting;
        assert!(!train(&f).0);
        let mut f = chain([Released; 3]);
        v(&mut f, 1).dirty = some(1);
        let (ok, text) = train(&f);
        assert!(!ok && text.contains("sde: 1.0.0 is released, but 1 file changed since"), "{text}");
    }
}
