//! `release train` (pre-releases, candidates, releases), `--next` and `status`.

use super::facts::{self, Facts};
use super::file::{Member, Train};
use super::plan::{self, Action, Mode, Plan, Selection, Step};
use crate::state::{Phase, Pre};
use crate::ui::Ui;
use crate::{gh, git, pins, sh};
use anyhow::{Context, Result, bail};

/// `release train status`.
pub fn status(train: &Train) -> Result<()> {
    train.print_file();
    let facts = facts::collect(&train.members)?;
    let pins = std::thread::scope(|s| {
        let threads: Vec<Vec<_>> = train
            .members
            .iter()
            .map(|m| m.pins.iter().map(|p| s.spawn(|| pins::status(&m.root, p))).collect())
            .collect();
        let join = |list: Vec<std::thread::ScopedJoinHandle<_>>| {
            list.into_iter().map(|t| t.join().expect("reading a pin")).collect::<Result<Vec<_>>>()
        };
        threads.into_iter().map(join).collect::<Result<Vec<_>>>()
    })?;
    for &i in &train.order {
        let (m, f) = (&train.members[i], &facts[i]);
        println!("{}  ({})", m.name, m.root.display());
        println!("  {}", describe(f));
        for (p, s) in m.pins.iter().zip(&pins[i]) {
            let flags = s.flags(&p.tag_prefix);
            let up = super::file::upstream_of(&train.members, p)
                .map_or("outside the train".to_string(), |u| format!("member {}", train.members[u].name));
            println!(
                "  pin {:<10} {:<24} latest {:<24} {}  ({up})",
                p.name,
                s.pinned,
                s.upstream.final_tag.as_deref().unwrap_or("-"),
                if flags.is_empty() { "ok".to_string() } else { flags.join(" ") }
            );
        }
    }
    Ok(())
}

/// One line on the state of a member's version.
fn describe(f: &Facts) -> String {
    let Some(v) = &f.version else {
        return "no release of its own".into();
    };
    let state = match v.phase {
        Phase::Released if v.late.is_empty() => format!("released ({})", v.tag),
        Phase::Released => format!("released ({}); {} file(s) changed since, in no version yet", v.tag, v.late.len()),
        Phase::Promoting => format!("its release was interrupted ({} is there)", v.tag),
        Phase::Empty if v.commits > 0 => format!("not released, no release notes yet; {} commit(s) since the last release", v.commits),
        Phase::Empty => "not released, nothing in it yet".into(),
        Phase::Open => {
            let what = if v.dated { "release candidate" } else { "pre-release" };
            let pre = match v.pre {
                Pre::None => format!("no {what}"),
                Pre::Finished(_) => format!("{what} is current"),
                Pre::Unfinished(_) => format!("{what} is not finished"),
                Pre::Outdated(_) => format!("changed since its {what}"),
            };
            format!("not released; {pre}")
        }
    };
    format!("{}: {state}", v.version)
}

/// Run this binary on a member: `release -C <root> <args>`.
fn release(m: &Member, args: &[&str], ui: &Ui) -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut all = vec!["-C", sh::path_str(&m.root)?];
    if ui.yes {
        all.push("-y");
    }
    all.extend_from_slice(args);
    sh::run(sh::path_str(&exe)?, &all).with_context(|| format!("member {}: `release {}` failed", m.name, args.join(" ")))
}

/// `release train`, `--rc` and `--release`: plan, refuse or ask, carry out.
pub fn run(train: &Train, ui: &Ui, mode: Mode) -> Result<()> {
    gh::require_login()?;
    train.print_file();
    let facts = facts::collect(&train.members)?;
    let plan = plan::plan(&facts, mode, &Selection { order: &train.order, picked: &train.picked, pin_only: &train.pin_only });
    print_plan(&facts, &plan, mode);
    if !plan.problems.is_empty() {
        let list: Vec<String> = plan.problems.iter().map(|p| format!("  {p}")).collect();
        bail!("the train does not start; nothing was changed:\n{}", list.join("\n"));
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was changed.");
        return Ok(());
    }
    let again = format!("`release train{}` again goes on from there", mode.args());
    for s in &plan.steps {
        let m = &train.members[s.member];
        if s.action == Action::Tell {
            tell(m, s);
            continue;
        }
        println!("\n=== {} ===", m.name);
        if !ui.confirm(&format!("{}?", step(&facts, s, mode)))? {
            bail!("stopped before {}; {again}", m.name);
        }
        carry_out(m, s, ui).with_context(|| format!("the train stopped at {}; once that is solved, {again}", m.name))?;
    }
    println!("\nTrain done. {}", summary(&facts, &plan, mode));
    if mode == Mode::Release {
        offer_next(train, &plan, ui)?;
    }
    Ok(())
}

fn carry_out(m: &Member, s: &Step, ui: &Ui) -> Result<()> {
    for (k, tag) in &s.pins {
        release(m, &["pin", &m.pins[*k].name, tag], ui)?;
    }
    match s.action {
        Action::PreRelease => release(m, &[], ui),
        // Its pins name the upstreams' candidates, which only the train may do.
        Action::Candidate => release(m, &["--rc", "--pre-pins"], ui),
        Action::Release => {
            // Builds only if the pins, its own or a shared library's, changed it.
            release(m, &["--rc"], ui)?;
            release(m, &["--release"], ui)
        }
        Action::FinishRelease => release(m, &["--release"], ui),
        Action::Pin | Action::Tell => Ok(()),
    }
}

/// A member without a release of its own (a website) publishes by its own
/// procedure: the train names its re-pins, never runs them.
fn tell(m: &Member, s: &Step) {
    println!("\n{}: not changed by the train; by hand, in {}:", m.name, m.root.display());
    for (k, t) in &s.pins {
        println!("  {}", m.pins[*k].update.replace("{tag}", t));
    }
}

/// "sde: pin cuasm to v1.1.0-pre; release candidate v1.1.0-pre".
fn step(facts: &[Facts], s: &Step, mode: Mode) -> String {
    let f = &facts[s.member];
    let mut parts: Vec<String> = s.pins.iter().map(|(k, t)| format!("pin {} to {t}", f.pins[*k].name)).collect();
    let tag = s.tag.as_deref().unwrap_or_default();
    parts.push(match s.action {
        Action::PreRelease => format!("pre-release {tag}"),
        Action::Candidate => format!("release candidate {tag}"),
        Action::Release if s.pins.is_empty() => format!("release {tag}"),
        Action::Release => format!("build the candidate again; release {tag}"),
        Action::FinishRelease => format!("finish the interrupted release {tag}"),
        Action::Pin => "no release (pin only)".into(),
        Action::Tell => format!("no release of its own: by hand after this{}", mode.args()),
    });
    format!("{}: {}", f.name, parts.join("; "))
}

fn print_plan(facts: &[Facts], plan: &Plan, mode: Mode) {
    println!("Plan:");
    for s in &plan.steps {
        println!("  {}", step(facts, s, mode));
    }
    for (i, why) in &plan.skipped {
        println!("  {}: nothing to do ({why})", facts[*i].name);
    }
    for w in &plan.warnings {
        println!("Warning: {w}");
    }
}

/// "Released: cuasm v1.1.0, sde v1.1.0. Skipped: sdk (released, nothing new)."
fn summary(facts: &[Facts], plan: &Plan, mode: Mode) -> String {
    let done = |pin: bool| -> Vec<String> {
        plan.steps
            .iter()
            .filter(|s| s.action != Action::Tell && (s.action == Action::Pin) == pin)
            .map(|s| format!("{} {}", facts[s.member].name, s.tag.as_deref().unwrap_or_default()).trim_end().to_string())
            .collect()
    };
    let what = match mode {
        Mode::Pre => "Pre-released",
        Mode::Rc => "Release candidates",
        Mode::Release => "Released",
    };
    let cut = done(false);
    let mut out = format!("{what}: {}.", if cut.is_empty() { "nothing".to_string() } else { cut.join(", ") });
    if !done(true).is_empty() {
        out.push_str(&format!(" Only pinned: {}.", done(true).join(", ")));
    }
    let skipped: Vec<String> = plan.skipped.iter().map(|(i, why)| format!("{} ({why})", facts[*i].name)).collect();
    if !skipped.is_empty() {
        out.push_str(&format!(" Skipped: {}.", skipped.join(", ")));
    }
    out
}

/// After the releases: their next versions, if that is wanted now. `--yes`
/// answers the releases' questions, not this one.
fn offer_next(train: &Train, plan: &Plan, ui: &Ui) -> Result<()> {
    let done: Vec<&Member> = plan
        .steps
        .iter()
        .filter(|s| matches!(s.action, Action::Release | Action::FinishRelease))
        .map(|s| &train.members[s.member])
        .collect();
    if done.is_empty() {
        return Ok(());
    }
    if ui.yes {
        println!("Their next versions are not started under --yes:  release train --next");
        return Ok(());
    }
    let names: Vec<&str> = done.iter().map(|m| m.name.as_str()).collect();
    if ui.confirm(&format!("Start the next version of {} (release train --next)?", names.join(", ")))? {
        for m in done {
            release(m, &["--next"], ui)?;
        }
    }
    Ok(())
}

/// `release train --next`: the next version of every released member.
pub fn next(train: &Train, ui: &Ui) -> Result<()> {
    gh::require_login()?;
    train.print_file();
    let facts = facts::collect(&train.members)?;
    let mut start = Vec::new();
    for &i in &train.picked {
        match facts[i].version.as_ref().map(|v| v.phase) {
            Some(Phase::Released) => start.push(i),
            _ => println!("  {}: nothing to do ({})", facts[i].name, describe(&facts[i])),
        }
    }
    let names: Vec<&str> = start.iter().map(|&i| facts[i].name.as_str()).collect();
    if names.is_empty() {
        println!("No member is released: no next version to start.");
        return Ok(());
    }
    println!("Next version: {}", names.join(", "));
    let problems: Vec<String> = start
        .iter()
        .filter_map(|&i| Some((i, facts[i].version.as_ref()?)))
        .flat_map(|(i, v)| v.problems.iter().map(move |p| (i, p)))
        .map(|(i, p)| format!("  {}: {p}", facts[i].name))
        .collect();
    if !problems.is_empty() {
        bail!("no next version was started:\n{}", problems.join("\n"));
    }
    if ui.dry_run {
        println!("[dry-run] nothing was changed.");
        return Ok(());
    }
    ui.require_confirm("Start them?")?;
    for &i in &start {
        println!("\n=== {} ===", facts[i].name);
        release(&train.members[i], &["--next"], ui)?;
    }
    Ok(())
}

/// Every problem that keeps the members `picked` from `level`, as one error
/// listing them all. Products in one repository are checked once.
pub(super) fn check_members(members: &[Member], picked: &[usize], level: git::Strictness, what: &str) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    let mut problems = Vec::new();
    for &i in picked {
        let m = &members[i];
        let top = sh::capture("git", &["-C", sh::path_str(&m.root)?, "rev-parse", "--show-toplevel"])?;
        if seen.contains(&top) {
            continue;
        }
        seen.push(top.clone());
        for p in git::checkout_problems(std::path::Path::new(&top), level)? {
            problems.push(format!("  {}: {p}", m.name));
        }
    }
    if !problems.is_empty() {
        bail!("{what}:\n{}", problems.join("\n"));
    }
    Ok(())
}
