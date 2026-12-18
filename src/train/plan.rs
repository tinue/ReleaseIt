//! What a train does, decided from the members' facts before anything is
//! changed: the steps, who is skipped and why, and everything that keeps the
//! train from starting. No git and no GitHub here.

use super::facts::{Facts, Pin, Version};
use crate::pins::{is_pre, pre_tag, supersedes};
use crate::simplified;
use crate::state::{Phase, Pre};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// `release train`: pre-releases.
    Pre,
    /// `release train --rc`: release candidates.
    Rc,
    /// `release train --release`.
    Release,
}

impl Mode {
    /// The options that start this train.
    pub fn args(self) -> &'static str {
        match self {
            Mode::Pre => "",
            Mode::Rc => " --rc",
            Mode::Release => " --release",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    PreRelease,
    Candidate,
    /// The candidate again if re-pinning changed it, then the release.
    Release,
    /// Finish a release that was interrupted.
    FinishRelease,
    /// Only its pins: no release.
    Pin,
    /// No release of its own: its re-pins are only named.
    Tell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub member: usize,
    /// The pins to change (index into the member's pins), and to which tag.
    pub pins: Vec<(usize, String)>,
    pub action: Action,
    /// The tag it publishes; None when it publishes nothing.
    pub tag: Option<String>,
}

#[derive(Debug, Default)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// Members that do nothing, and why.
    pub skipped: Vec<(usize, String)>,
    pub warnings: Vec<String>,
    /// Members among the problems: something is new for them, and they have no
    /// version to take it.
    pub no_version: Vec<usize>,
    /// With one of these, of these members, the train does not start.
    pub problems: Vec<(usize, String)>,
}

impl Plan {
    /// The problems, each with its member's name.
    pub fn problem_lines(&self, facts: &[Facts]) -> Vec<String> {
        self.problems.iter().map(|(i, p)| format!("{}: {p}", facts[*i].name)).collect()
    }
}

/// Who takes part: indices of members.
pub struct Selection<'a> {
    /// All members, upstreams first.
    pub order: &'a [usize],
    pub picked: &'a [usize],
    pub pin_only: &'a [usize],
}

/// What a member offers its downstreams in this train.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Offer {
    /// A tag this train makes, or moves.
    New(String),
    /// The release this train makes of its candidate, as that was built.
    Promoted(String),
    /// A tag that is there already.
    There(String),
    /// It needs a new version first: whatever that will be is new.
    NextVersion,
    /// Nothing to pin, or nothing that may be pinned; why, if that stops a
    /// downstream.
    Nothing(Option<String>),
}

pub fn plan(facts: &[Facts], mode: Mode, sel: &Selection) -> Plan {
    let mut p = Plan::default();
    let mut offers: Vec<Offer> = vec![Offer::Nothing(None); facts.len()];
    for &i in sel.order {
        offers[i] = member(facts, mode, sel, i, &offers, &mut p);
    }
    p.steps.sort_by_key(|s| turn(facts, sel, s));
    p
}

/// When a step is carried out: in train order, but a member that only gets its
/// pins gets them right after the last upstream the train works on. Should the
/// next product fail, the pins are made.
fn turn(facts: &[Facts], sel: &Selection, s: &Step) -> (Option<usize>, bool) {
    let place = |i: usize| sel.order.iter().position(|&o| o == i);
    if s.action == Action::Pin {
        let ups = facts[s.member].pins.iter().filter_map(|p| p.up);
        let last = ups.filter(|u| sel.picked.contains(u) && !sel.pin_only.contains(u)).filter_map(place).max();
        if last.is_some() {
            return (last, true);
        }
    }
    (place(s.member), false)
}

/// Decide for member `i`; its upstreams are decided.
fn member(facts: &[Facts], mode: Mode, sel: &Selection, i: usize, offers: &[Offer], plan: &mut Plan) -> Offer {
    let m = &facts[i];
    let name = &m.name;
    // The pins that have something new to take, and what.
    let mut news: Vec<(usize, &Offer)> = Vec::new();
    let mut stopped: Vec<String> = Vec::new();
    for (k, pin) in m.pins.iter().enumerate() {
        let Some(up) = pin.up else { continue };
        match &offers[up] {
            Offer::Nothing(Some(why)) if is_pre(&pin.tag) || mode != Mode::Release => {
                stopped.push(format!("pin {} is on {}: {why}", pin.name, pin.tag));
            }
            Offer::Nothing(_) => {}
            Offer::Promoted(t) if names_build_of(pin, t) => {}
            Offer::New(_) | Offer::Promoted(_) | Offer::NextVersion => news.push((k, &offers[up])),
            Offer::There(t) if newer(pin, t) => news.push((k, &offers[up])),
            Offer::There(_) => {}
        }
    }
    let repins: Vec<(usize, String)> = news
        .iter()
        .filter_map(|(k, o)| match o {
            Offer::New(t) | Offer::Promoted(t) | Offer::There(t) => Some((*k, t.clone())),
            _ => None,
        })
        .collect();

    if !sel.picked.contains(&i) {
        plan.skipped.push((i, "left out".into()));
        for (k, o) in &news {
            if let (Offer::New(t) | Offer::Promoted(t), Some(up)) = (o, m.pins[*k].up) {
                let below = downstreams(facts, sel, i);
                plan.warnings.push(format!(
                    "{name} is left out and does not get {} {}{}",
                    facts[up].name,
                    number(t, &m.pins[*k].prefix),
                    if below.is_empty() { String::new() } else { format!("; through it, neither do: {}", below.join(", ")) }
                ));
            }
        }
        return m.version.as_ref().map_or(Offer::Nothing(None), |v| standing(name, v, mode));
    }
    let Some(v) = &m.version else {
        if mode == Mode::Release && !repins.is_empty() {
            plan.steps.push(Step { member: i, pins: repins, action: Action::Tell, tag: None });
        } else {
            plan.skipped.push((i, "no release of its own".into()));
        }
        return Offer::Nothing(None);
    };
    if let Some(b) = &v.newer_branch {
        plan.problems.push((i, format!("{} is checked out, but origin has {b} already:  git checkout {b}", v.version)));
    }
    if sel.pin_only.contains(&i) {
        if repins.is_empty() {
            plan.skipped.push((i, "nothing to pin (pin only)".into()));
        } else {
            if v.phase != Phase::Open && v.phase != Phase::Empty && v.dev {
                plan.problems.push((
                    i,
                    format!("{} is released; start its next version before pinning it:  release -C {} --next", v.version, m.dir),
                ));
            }
            plan.problems.extend(v.problems.iter().map(|p| (i, p.clone())));
            check_by_commit(i, m, &repins, plan);
            plan.steps.push(Step { member: i, pins: repins, action: Action::Pin, tag: None });
        }
        return standing(name, v, mode);
    }

    let action = match v.phase {
        Phase::Promoting if mode == Mode::Release => Action::FinishRelease,
        Phase::Promoting => {
            plan.problems.push((
                i,
                format!("the release of {} was interrupted; finish it first:  release -C {} --release", v.version, m.dir),
            ));
            return Offer::New(v.tag.clone());
        }
        Phase::Released | Phase::Empty => return no_version(facts, i, v, &news, plan),
        Phase::Open => match mode {
            Mode::Pre => Action::PreRelease,
            Mode::Rc => Action::Candidate,
            Mode::Release => Action::Release,
        },
    };
    let tag = if mode == Mode::Release { v.tag.clone() } else { v.pre_tag() };
    let finished = matches!(v.pre, Pre::Finished(_));
    if mode != Mode::Release && repins.is_empty() && stopped.is_empty() && finished && (mode == Mode::Pre || v.dated) {
        let what = if mode == Mode::Rc { "release candidate" } else { "pre-release" };
        plan.skipped.push((i, format!("{what} {tag} is current")));
        return Offer::There(tag);
    }

    let mut problems = v.problems.clone();
    problems.extend(stopped);
    let builds = action != Action::FinishRelease && !(action == Action::Release && finished && repins.is_empty());
    problems.extend(v.unbuildable.clone().filter(|_| builds));
    if action == Action::Release
        && let Some(why) = no_candidate(m, v)
    {
        problems.push(format!("{why}: `release train --rc` first"));
    } else if builds
        && mode != Mode::Pre
        && let Some(why) = &v.unsimplified
    {
        // It is built by `--rc`, which wants the tag.
        problems.push(format!("{}: {}", simplified::refusal(why), simplified::remedy(&format!("release train{}", mode.args()))));
    }
    if mode != Mode::Pre && action != Action::FinishRelease {
        for pin in m.pins.iter().filter(|p| p.up.is_none()) {
            if is_pre(&pin.tag) {
                problems.push(format!("pin {} is the pre-release {} of {}, which is not in the train", pin.name, pin.tag, pin.repo));
            } else if !pin.exists {
                problems.push(format!("pin {}: {} has no tag {}", pin.name, pin.repo, pin.tag));
            } else if pin.by_build && !pin.current {
                problems.push(format!(
                    "pin {} names another build than {} of {}:  release -C {} pin {0} {1}",
                    pin.name, pin.tag, pin.repo, m.dir
                ));
            }
        }
    }
    plan.problems.extend(problems.into_iter().map(|p| (i, p)));
    check_by_commit(i, m, &repins, plan);
    let pins = if action == Action::FinishRelease { vec![] } else { repins };
    plan.steps.push(Step { member: i, pins, action, tag: Some(tag.clone()) });
    if builds { Offer::New(tag) } else { Offer::Promoted(tag) }
}

/// Whether `pin` names the candidate that becomes the release `tag`: nothing
/// changes for it then.
fn names_build_of(pin: &Pin, tag: &str) -> bool {
    pin.by_build && pin.current && (pin.tag == tag || pin.tag == pre_tag(tag))
}

/// What a member that does nothing in this train offers: its newest release,
/// or, for pre-releases and candidates, the pre-release of its open version.
fn standing(name: &str, v: &Version, mode: Mode) -> Offer {
    let last = || v.last_final.clone().map_or(Offer::Nothing(None), Offer::There);
    match v.phase {
        Phase::Promoting => Offer::Nothing(Some(format!("the release of {name} {} was interrupted", v.version))),
        Phase::Released | Phase::Empty => last(),
        Phase::Open if mode == Mode::Release => match v.pre {
            Pre::None => last(),
            _ => Offer::Nothing(Some(format!("{name} {} is not released; release it in this train", v.version))),
        },
        Phase::Open => match v.pre {
            Pre::None => last(),
            Pre::Unfinished(_) => Offer::Nothing(Some(format!("the pre-release of {name} {} is not finished", v.version))),
            Pre::Outdated(_) | Pre::Finished(_) => Offer::There(v.pre_tag()),
        },
    }
}

/// A released or empty member: skipped when there is nothing new for it, and
/// reported when there is, for it has no version to take it.
fn no_version(facts: &[Facts], i: usize, v: &Version, news: &[(usize, &Offer)], plan: &mut Plan) -> Offer {
    let m = &facts[i];
    let name = &m.name;
    let released = v.phase == Phase::Released;
    let mut why = Vec::new();
    let mut notes = Vec::new();
    for (k, offer) in news {
        let pin = &m.pins[*k];
        let up = pin.up.map_or(pin.name.as_str(), |u| facts[u].name.as_str());
        match offer {
            Offer::New(t) | Offer::Promoted(t) | Offer::There(t) => {
                let n = number(t, &pin.prefix);
                let is = if !matches!(offer, Offer::There(_)) { "in this train" } else { "newer than its pin" };
                why.push(format!("{up} {n} is {is}"));
                notes.push(format!("{up} {n}"));
            }
            _ => {
                why.push(format!("{up} needs a new version"));
                notes.push(format!("{up} <its next version>"));
            }
        }
    }
    // Another product re-pinned a library they share.
    for (k, pin) in m.pins.iter().enumerate() {
        if let Some(was) = &pin.was
            && pin.up.is_some()
            && !news.iter().any(|(n, _)| *n == k)
        {
            why.push(format!("its pin {} went from {was} to {}", pin.name, pin.tag));
            notes.push(format!("{} {}", pin.name, number(&pin.tag, &pin.prefix)));
        }
    }
    if !why.is_empty() {
        let mut s = format!("{}, but {name} has no version to take it.\n", why.join(" and "));
        if released {
            s.push_str(&format!("     {} is released:\n       release -C {} --next\n       then add to its {}", v.version, m.dir, m.changelog));
        } else {
            s.push_str(&format!("     {} is started, its CHANGELOG entry is empty:\n       add to {}", v.version, m.changelog));
        }
        s.push_str(", commit and push:");
        s.push_str(&notes.iter().map(|n| format!("  - **{n}**")).collect::<Vec<_>>().join("\n"));
        s.push_str(&format!("\n     or leave it out: --skip {name}"));
        plan.problems.push((i, s));
        plan.no_version.push(i);
        return Offer::NextVersion;
    }
    if released && !v.late.is_empty() {
        plan.problems.push((
            i,
            format!(
                "{} is released, but {} file(s) changed since:  release -C {} --next, or --skip {name}",
                v.version,
                v.late.len(),
                m.dir
            ),
        ));
        return Offer::NextVersion;
    }
    if released {
        plan.skipped.push((i, "released, nothing new".into()));
        if v.late_shared > 0 {
            plan.warnings.push(format!(
                "{name}: {} shared file(s) outside its directory changed since {}",
                v.late_shared, v.tag
            ));
        }
        // Nothing of the released version is lost by this, only newer work.
        plan.warnings.extend(m.git.uncommitted().into_iter().chain(m.git.unpushed()).map(|p| format!("{name}: {p}")));
    } else {
        plan.skipped.push((i, format!("{} is empty", v.version)));
        if v.commits > 0 {
            plan.warnings.push(format!(
                "{name}: the {} entry of {} is empty, but there are {} commit(s) since {}",
                v.version,
                m.changelog,
                v.commits,
                v.last_final.as_deref().unwrap_or("the start")
            ));
        }
    }
    v.last_final.clone().map_or(Offer::Nothing(None), Offer::There)
}

/// Why the member has no release candidate of what it is now; None when it has.
fn no_candidate(m: &Facts, v: &Version) -> Option<String> {
    let tag = v.pre_tag();
    if !v.dated {
        return Some(format!("{} has no release candidate", v.version));
    }
    // A run of this train that stopped re-pinned it to the releases: that is
    // what outdated the candidate, and it is built again anyway.
    let on_finals = m.pins.iter().all(|p| !is_pre(&p.tag));
    match &v.pre {
        Pre::Finished(_) => None,
        Pre::Outdated(_) if v.only_pins_changed => None,
        Pre::Unfinished(_) if on_finals && !m.pins.is_empty() => None,
        Pre::None => Some(format!("{} has no release candidate", v.version)),
        Pre::Unfinished(_) => Some(format!("the release candidate {tag} is not finished")),
        Pre::Outdated(_) => Some(format!("it changed since the release candidate {tag}")),
    }
}

/// A `-pre` tag moves: a pin to one must record the commit too.
fn check_by_commit(i: usize, m: &Facts, repins: &[(usize, String)], plan: &mut Plan) {
    for (k, t) in repins {
        if is_pre(t) && !m.pins[*k].by_commit {
            plan.problems.push((
                i,
                format!(
                    "pin {} would name {t}, whose tag moves, without its commit: add `commit` to its `read` in {}/release.yaml",
                    m.pins[*k].name, m.dir
                ),
            ));
        }
    }
}

/// Whether `tag` is something new for `pin`: a later version, the release of
/// the pre-release it names, or the same `-pre` at another commit (`by: build`:
/// another build of the same release). Never an older one.
pub(super) fn newer(pin: &Pin, tag: &str) -> bool {
    if pin.tag == tag {
        return (is_pre(tag) || pin.by_build) && !pin.current;
    }
    supersedes(tag, &pin.tag, &pin.prefix).unwrap_or(true)
}

/// The members in the train below `i`, through any number of pins.
fn downstreams(facts: &[Facts], sel: &Selection, i: usize) -> Vec<String> {
    let mut below = vec![i];
    for &j in sel.order {
        if facts[j].pins.iter().any(|p| p.up.is_some_and(|u| below.contains(&u))) {
            below.push(j);
        }
    }
    below[1..].iter().filter(|j| sel.picked.contains(j)).map(|&j| facts[j].name.clone()).collect()
}

/// "1.1.0" of "up-v1.1.0-pre".
pub(super) fn number<'a>(tag: &'a str, prefix: &str) -> &'a str {
    let t = tag.strip_prefix(prefix).unwrap_or(tag);
    let t = t.strip_prefix('v').unwrap_or(t);
    t.strip_suffix("-pre").unwrap_or(t)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::git::Checkout;

    pub(in crate::train) fn version(number: &str, phase: Phase) -> Version {
        Version {
            version: number.into(),
            tag: format!("v{number}"),
            phase,
            pre: Pre::None,
            dated: false,
            only_pins_changed: false,
            last_final: Some(if phase == Phase::Released { format!("v{number}") } else { "v1.0.0".into() }),
            late: vec![],
            late_shared: 0,
            commits: 0,
            problems: vec![],
            newer_branch: None,
            unbuildable: None,
            dev: true,
            unsimplified: None,
            dirty: vec![],
            incoming: vec![],
            wrong_branch: None,
            branch_version: None,
        }
    }

    pub(in crate::train) fn on(up: usize, tag: &str) -> Pin {
        Pin { name: format!("p{up}"), up: Some(up), tag: tag.into(), current: true, exists: true, by_commit: true, ..Pin::default() }
    }

    pub(in crate::train) fn facts(name: &str, v: Version, pins: Vec<Pin>) -> Facts {
        Facts { name: name.into(), dir: format!("../{name}"), changelog: "CHANGELOG.md".into(), version: Some(v), pins, git: Checkout { branch: Some("dev".into()), ..Checkout::default() } }
    }

    /// cuasm <- sde <- emu, in `phases`, with 1.1.0 under way and the last
    /// releases pinned.
    pub(in crate::train) fn chain(phases: [Phase; 3]) -> Vec<Facts> {
        let v = |p| version(if p == Phase::Released { "1.0.0" } else { "1.1.0" }, p);
        vec![
            facts("cuasm", v(phases[0]), vec![]),
            facts("sde", v(phases[1]), vec![on(0, "v1.0.0")]),
            facts("emu", v(phases[2]), vec![on(1, "v1.0.0")]),
        ]
    }

    /// All of `f` with a finished release candidate, pinned to each other's.
    pub(in crate::train) fn candidates() -> Vec<Facts> {
        let mut f = chain([Phase::Open; 3]);
        for m in &mut f {
            let v = m.version.as_mut().unwrap();
            (v.pre, v.dated) = (Pre::Finished("c".into()), true);
            m.pins.iter_mut().for_each(|p| p.tag = "v1.1.0-pre".into());
        }
        f
    }

    pub(in crate::train) fn v(f: &mut [Facts], i: usize) -> &mut Version {
        f[i].version.as_mut().unwrap()
    }

    fn without(f: &[Facts], mode: Mode, skip: &[usize]) -> Plan {
        let order: Vec<usize> = (0..f.len()).collect();
        let picked: Vec<usize> = order.iter().copied().filter(|i| !skip.contains(i)).collect();
        plan(f, mode, &Selection { order: &order, picked: &picked, pin_only: &[] })
    }

    fn all(f: &[Facts], mode: Mode) -> Plan {
        without(f, mode, &[])
    }

    fn members(p: &Plan) -> Vec<usize> {
        p.steps.iter().map(|s| s.member).collect()
    }

    use Phase::{Empty, Open, Promoting, Released};

    #[test]
    fn a_released_upstream_is_skipped_and_the_rest_goes_on() {
        // 1: cuasm is released, sde has work.
        for mode in [Mode::Pre, Mode::Rc] {
            let p = all(&chain([Released, Open, Open]), mode);
            assert_eq!((members(&p), p.problems.len()), (vec![1, 2], 0), "{p:?}");
            assert!(p.steps[0].pins.is_empty());
            assert_eq!(p.steps[1].pins, [(0, "v1.1.0-pre".to_string())]);
            assert_eq!(p.skipped, [(0, "released, nothing new".to_string())]);
        }
    }

    #[test]
    fn an_empty_member_with_current_pins_is_skipped() {
        // 2 and 4: only --next ran; a commit without a CHANGELOG line is counted.
        let mut f = chain([Released, Empty, Released]);
        let p = all(&f, Mode::Pre);
        assert!(p.steps.is_empty() && p.problems.is_empty() && p.warnings.is_empty(), "{p:?}");
        assert_eq!(p.skipped[1].1, "1.1.0 is empty");
        v(&mut f, 1).commits = 2;
        assert!(all(&f, Mode::Pre).warnings[0].contains("sde: the 1.1.0 entry of CHANGELOG.md is empty, but there are 2 commit(s)"));
    }

    #[test]
    fn a_new_upstream_needs_a_version_to_take_it_all_the_way_down() {
        // 3 and 5: empty or released below something new. The open emulator
        // alone is no reason to start: sde is reported.
        for (sde, says) in [(Empty, "1.1.0 is started, its CHANGELOG entry is empty"), (Released, "release -C ../sde --next")] {
            for mode in [Mode::Pre, Mode::Rc] {
                let p = all(&chain([Open, sde, Open]), mode);
                assert_eq!(p.problems.len(), 1, "{p:?}");
                assert!(p.problems[0].1.contains("cuasm 1.1.0 is in this train, but sde has no version"), "{p:?}");
                assert!(p.problems[0].1.contains(says) && p.problems[0].1.contains("- **cuasm 1.1.0**"), "{p:?}");
            }
        }
        let p = all(&chain([Open, Released, Released]), Mode::Pre);
        assert_eq!(p.problems.len(), 2);
        assert!(p.problems[1].1.contains("sde needs a new version, but emu has no version to take it"), "{p:?}");
        // A release newer than the pin, made outside this train.
        let mut f = chain([Released, Released, Released]);
        (v(&mut f, 0).version, v(&mut f, 0).last_final) = ("1.1.0".into(), Some("v1.1.0".into()));
        assert!(all(&f, Mode::Pre).problems[0].1.contains("cuasm 1.1.0 is newer than its pin"));
    }

    #[test]
    fn leaving_a_member_out_says_who_misses_what() {
        let p = without(&chain([Open, Released, Open]), Mode::Pre, &[1]);
        assert!(p.problems.is_empty(), "{p:?}");
        assert_eq!(members(&p), [0, 2]);
        assert!(p.steps[1].pins.is_empty(), "emu stays on sde's last release");
        assert_eq!(p.warnings, ["sde is left out and does not get cuasm 1.1.0; through it, neither do: emu"]);
    }

    #[test]
    fn work_after_a_release_is_an_error() {
        // 9: --next forgotten.
        let mut f = chain([Released; 3]);
        v(&mut f, 1).late = vec!["a".into(), "b".into(), "c".into()];
        v(&mut f, 0).late_shared = 1;
        let p = all(&f, Mode::Pre);
        assert!(p.problem_lines(&f)[0].contains("sde: 1.0.0 is released, but 3 file(s) changed since"), "{p:?}");
        assert!(p.warnings[0].contains("cuasm: 1 shared file(s)"));
        assert!(without(&f, Mode::Pre, &[1]).problems.is_empty());
    }

    #[test]
    fn only_a_finished_current_build_is_done() {
        // 11: the tag alone proves nothing.
        let mut f = chain([Open; 3]);
        for pre in [Pre::None, Pre::Unfinished("c".into()), Pre::Outdated(None)] {
            v(&mut f, 0).pre = pre;
            assert_eq!(members(&all(&f, Mode::Pre)), [0, 1, 2]);
        }
        let mut f = candidates();
        for mode in [Mode::Pre, Mode::Rc] {
            let p = all(&f, mode);
            assert!(p.steps.is_empty() && p.skipped.len() == 3, "{p:?}");
        }
        // Moved under its pin: the same tag at another commit.
        f[1].pins[0].current = false;
        assert_eq!(all(&f, Mode::Pre).steps[0].pins, [(0, "v1.1.0-pre".to_string())]);
        assert_eq!(members(&all(&f, Mode::Pre)), [1, 2]);
        // A pre-release is no candidate.
        let mut f = candidates();
        v(&mut f, 0).dated = false;
        assert_eq!(members(&all(&f, Mode::Pre)), [] as [usize; 0]);
        assert_eq!(members(&all(&f, Mode::Rc)), [0, 1, 2]);
    }

    #[test]
    fn a_release_needs_every_candidate() {
        let mut f = candidates();
        let p = all(&f, Mode::Release);
        assert!(p.problems.is_empty(), "{p:?}");
        assert_eq!(p.steps[1], Step { member: 1, pins: vec![(0, "v1.1.0".into())], action: Action::Release, tag: Some("v1.1.0".into()) });
        v(&mut f, 0).pre = Pre::Outdated(None);
        v(&mut f, 1).pre = Pre::Unfinished("c".into());
        v(&mut f, 2).dated = false;
        let p = all(&f, Mode::Release);
        assert_eq!(p.problems.len(), 3, "{p:?}");
        assert!(p.problem_lines(&f)[0].contains("cuasm: it changed since the release candidate v1.1.0-pre: `release train --rc` first"));
        assert!(p.problem_lines(&f)[1].contains("sde: the release candidate v1.1.0-pre is not finished"));
        assert!(p.problem_lines(&f)[2].contains("emu: 1.1.0 has no release candidate"));
    }

    #[test]
    fn a_candidate_wants_the_simplified_tag() {
        let mut f = chain([Open; 3]);
        v(&mut f, 1).unsimplified = Some("2 commit(s) behind".into());
        assert!(all(&f, Mode::Pre).problems.is_empty());
        let lines = all(&f, Mode::Rc).problem_lines(&f);
        assert!(lines.len() == 1 && lines[0].starts_with("sde: the local tag 'simplified' is 2 commit(s) behind: "), "{lines:?}");
        assert!(lines[0].ends_with("release train --rc --mark-simplified"), "{lines:?}");

        // Released as it was built: cuasm. Built again on its final pins: sde.
        let mut f = candidates();
        for i in [0, 1] {
            v(&mut f, i).unsimplified = Some("2 commit(s) behind".into());
        }
        let p = all(&f, Mode::Release);
        assert_eq!(p.problems.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [1], "{p:?}");
        assert!(all(&f, Mode::Rc).problems.is_empty(), "current already");
    }

    #[test]
    fn a_release_that_stopped_is_run_again() {
        // cuasm is released; sde is re-pinned to it, and its build failed or
        // did not start.
        for (pre, only_pins) in [(Pre::Unfinished("c".into()), false), (Pre::Outdated(None), true)] {
            let mut f = candidates();
            (v(&mut f, 0).phase, v(&mut f, 0).last_final) = (Released, Some("v1.1.0".into()));
            f[1].pins[0].tag = "v1.1.0".into();
            (v(&mut f, 1).pre, v(&mut f, 1).only_pins_changed) = (pre, only_pins);
            let p = all(&f, Mode::Release);
            assert!(p.problems.is_empty(), "{p:?}");
            assert_eq!(members(&p), [1, 2]);
        }
        // Stopped within cuasm's release: that is finished first.
        let mut f = candidates();
        v(&mut f, 0).phase = Promoting;
        let p = all(&f, Mode::Release);
        assert!(p.problems.is_empty() && p.steps[0].action == Action::FinishRelease, "{p:?}");
        assert!(all(&f, Mode::Pre).problems[0].1.contains("release -C ../cuasm --release"));
        // Left out, its downstreams cannot go on either.
        assert!(without(&f, Mode::Release, &[0]).problems[0].1.contains("was interrupted"));
    }

    #[test]
    fn a_pin_never_names_a_pre_release_in_a_release() {
        // Started past sde, which is not released.
        let p = without(&candidates(), Mode::Release, &[0, 1]);
        assert!(p.problem_lines(&candidates())[0].contains("emu: pin p1 is on v1.1.0-pre: sde 1.1.0 is not released"), "{p:?}");
        // Outside the train.
        let mut f = candidates();
        f[0].pins = vec![Pin { name: "x".into(), repo: "me/x".into(), tag: "v2.0.0-pre".into(), exists: true, ..Pin::default() }];
        for mode in [Mode::Rc, Mode::Release] {
            v(&mut f, 0).dated = mode == Mode::Release;
            assert!(all(&f, mode).problems[0].1.contains("pin x is the pre-release v2.0.0-pre of me/x"));
        }
        (f[0].pins[0].tag, f[0].pins[0].exists) = ("v2.0.0".into(), false);
        assert!(all(&f, Mode::Release).problems[0].1.contains("me/x has no tag v2.0.0"));
    }

    #[test]
    fn a_pre_release_is_pinned_by_commit() {
        let mut f = chain([Open; 3]);
        f[1].pins[0].by_commit = false;
        for mode in [Mode::Pre, Mode::Rc] {
            assert!(all(&f, mode).problems[0].1.contains("add `commit` to its `read` in ../sde/release.yaml"));
        }
        // Final tags never move.
        let mut f = candidates();
        f[1].pins[0].by_commit = false;
        assert!(all(&f, Mode::Release).problems.is_empty());
    }

    /// Pins by build are right as they are once the candidate is released.
    #[test]
    fn a_promoted_build_is_nothing_new() {
        let by_build = || {
            let mut f = candidates();
            f.iter_mut().flat_map(|m| &mut m.pins).for_each(|p| p.by_build = true);
            f
        };
        let mut f = by_build();
        v(&mut f, 2).unsimplified = Some("2 commit(s) behind".into());
        let p = all(&f, Mode::Release);
        assert!(p.problems.is_empty() && members(&p) == [0, 1, 2], "{p:?}");
        assert!(p.steps.iter().all(|s| s.pins.is_empty() && s.action == Action::Release), "{p:?}");
        // Its promotion was interrupted.
        let mut f = by_build();
        v(&mut f, 0).phase = Promoting;
        assert!(all(&f, Mode::Release).steps[1].pins.is_empty());
        // sde names another build of cuasm: it is built again, so emu is too.
        let mut f = by_build();
        f[1].pins[0].current = false;
        let p = all(&f, Mode::Release);
        assert_eq!([1, 2].map(|i| p.steps[i].pins.clone()), [1, 2].map(|_| vec![(0, "v1.1.0".to_string())]), "{p:?}");
        // The same once cuasm is released.
        (v(&mut f, 0).phase, v(&mut f, 0).last_final) = (Released, Some("v1.1.0".into()));
        f[1].pins[0].tag = "v1.1.0".into();
        assert_eq!(all(&f, Mode::Release).steps[0].pins, [(0, "v1.1.0".to_string())]);
        // Current, but on the last release.
        let mut f = by_build();
        f[1].pins[0].tag = "v1.0.0".into();
        assert_eq!(all(&f, Mode::Release).steps[1].pins, [(0, "v1.1.0".to_string())]);
        // Outside the train.
        let mut f = by_build();
        f[0].pins = vec![Pin { name: "x".into(), repo: "me/x".into(), tag: "v2.0.0".into(), exists: true, by_build: true, ..Pin::default() }];
        assert!(all(&f, Mode::Release).problems[0].1.contains("pin x names another build than v2.0.0 of me/x"));
    }

    #[test]
    fn a_shared_library_re_pinned_by_another_product_needs_a_version() {
        let mut f = chain([Released; 3]);
        f[2].pins[0].was = Some("v0.9.0".into());
        let p = all(&f, Mode::Pre);
        assert!(p.problems[0].1.contains("its pin p1 went from v0.9.0 to v1.0.0"), "{p:?}");
    }

    #[test]
    fn every_problem_is_reported_at_once() {
        // A candidate that is there is released without a build.
        let mut f = candidates();
        v(&mut f, 0).unbuildable = Some("gone".into());
        assert!(all(&f, Mode::Release).problems.is_empty());
        let mut f = chain([Open, Released, Open]);
        v(&mut f, 0).problems = vec!["uncommitted changes: x".into(), "1 unpushed commit(s) on 'dev'".into()];
        v(&mut f, 2).newer_branch = Some("dev-1.2.0".into());
        v(&mut f, 2).unbuildable = Some("gone".into());
        let p = all(&f, Mode::Pre);
        assert_eq!(p.problems.len(), 5, "{p:?}");
    }

    #[test]
    fn a_member_without_releases_is_told_after_a_release_only() {
        let mut f = candidates();
        f.push(Facts { name: "site".into(), pins: vec![on(2, "v1.0.0")], ..Facts::default() });
        assert_eq!(members(&all(&f, Mode::Pre)), [] as [usize; 0]);
        let p = all(&f, Mode::Release);
        assert_eq!(p.steps[3], Step { member: 3, pins: vec![(0, "v1.1.0".into())], action: Action::Tell, tag: None });
    }

    /// cuasm <- sde <- emu and cuasm <- sdk, started in sde (`emu`, `sdk` only
    /// get their pin) or in cuasm (`sde`, `sdk` do; `emu` is not in it).
    #[test]
    fn pins_go_before_the_next_product_and_no_further() {
        let mut f = candidates();
        f.push(facts("sdk", version("1.1.0", Open), vec![on(0, "v1.0.0")]));
        let order = [0, 1, 2, 3];
        let p = plan(&f, Mode::Release, &Selection { order: &order, picked: &order, pin_only: &[2, 3] });
        assert!(p.problems.is_empty(), "{p:?}");
        assert_eq!(members(&p), [0, 3, 1, 2]);

        let from_cuasm = Selection { order: &[0, 1, 3], picked: &[0, 1, 3], pin_only: &[1, 3] };
        let p = plan(&f, Mode::Release, &from_cuasm);
        assert_eq!(members(&p), [0, 1, 3]);
        assert!(p.skipped.is_empty() && p.warnings.is_empty() && p.problems.is_empty(), "{p:?}");

        // Released by hand, its next version started or not: its pins are left.
        for (phase, number) in [(Released, "1.1.0"), (Empty, "1.2.0")] {
            f[0].version = Some(Version { last_final: Some("v1.1.0".into()), ..version(number, phase) });
            for mode in [Mode::Pre, Mode::Rc, Mode::Release] {
                let p = plan(&f, mode, &from_cuasm);
                assert!(p.problems.is_empty(), "{p:?}");
                assert_eq!(members(&p), [1, 3]);
                assert!(p.steps.iter().all(|s| s.action == Action::Pin && s.pins == [(0, "v1.1.0".to_string())]), "{p:?}");
            }
        }
        // A released one has no branch to take the pin.
        v(&mut f, 3).phase = Released;
        assert!(plan(&f, Mode::Pre, &from_cuasm).problems[0].1.contains("start its next version before pinning it"));
    }

    #[test]
    fn pin_only() {
        let f = candidates();
        let order = [0, 1, 2];
        let p = plan(&f, Mode::Release, &Selection { order: &order, picked: &order, pin_only: &[1] });
        assert_eq!(p.steps[1], Step { member: 1, pins: vec![(0, "v1.1.0".into())], action: Action::Pin, tag: None });
        // What is below it would be released on a pre-release.
        assert!(p.problem_lines(&f)[0].contains("emu: pin p1 is on v1.1.0-pre"), "{p:?}");
    }
}
