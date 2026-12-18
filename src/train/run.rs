//! `release train status` and `release train run`.

use super::file::{Member, expand, load, load_all, order, select, upstream_of};
use crate::config::PinCfg;
use crate::git::{self, Strictness};
use crate::pins;
use crate::sh;
use crate::ui::Ui;
use anyhow::{Context, Result, bail};
use std::collections::BTreeMap;
use std::path::Path;

/// `release train status`.
pub fn status(file: &Path) -> Result<()> {
    let members = load(file)?;
    for i in order(&members)? {
        let m = &members[i];
        println!("{}  ({})", m.name, m.root.display());
        if let Some(v) = m.version()? {
            let tags = m.remote_tags()?;
            let tag = m.tag(&v);
            let last = m.last_final(&tags);
            let since = m.commits_since(last.as_deref())?;
            if tags.contains(&tag) {
                println!("  {v}: released ({tag}); {since} commit(s) since");
            } else {
                println!(
                    "  {v}: not released{}; {since} commit(s) since {}",
                    if tags.contains(&format!("{tag}-pre")) {
                        " (pre-release exists)"
                    } else {
                        ""
                    },
                    last.as_deref().unwrap_or("the start")
                );
            }
        } else {
            println!("  no release of its own");
        }
        for p in &m.pins {
            let s = pins::status(&m.root, p)?;
            let flags = s.flags(&p.tag_prefix);
            let up = upstream_of(&members, p).map_or("outside the train".to_string(), |u| {
                format!("member {}", members[u].name)
            });
            println!(
                "  pin {:<10} {:<24} latest {:<24} {}  ({up})",
                p.name,
                s.pinned,
                s.upstream.final_tag.as_deref().unwrap_or("-"),
                if flags.is_empty() {
                    "ok".to_string()
                } else {
                    flags.join(" ")
                }
            );
        }
    }
    Ok(())
}

/// Run this binary on a member: `release -C <root> <args>`.
fn release(m: &Member, args: &[&str], ui: &Ui) -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut all = vec!["-C", sh::path_str(&m.root)?];
    if ui.yes {
        all.push("-y");
    }
    all.extend_from_slice(args);
    sh::run(sh::path_str(&exe)?, &all)
        .with_context(|| format!("member {}: `release {}` failed", m.name, args.join(" ")))
}

/// `--pin-only`: the member's re-pins, committed and pushed on the branch it
/// is on; no release. Not on a released dev branch: that version is closed.
fn pin_member(m: &Member, repins: &[(&PinCfg, String)], ui: &Ui) -> Result<()> {
    if repins.is_empty() {
        println!("{}: nothing to pin (pin only)", m.name);
        return Ok(());
    }
    let plan: Vec<String> = repins.iter().map(|(p, t)| format!("pin {} to {t}", p.name)).collect();
    println!("{}: {} (pin only: no release)", m.name, plan.join("; "));
    let Some(cfg) = &m.cfg else {
        println!("{}: not changed by the train; by hand, in {}:", m.name, m.root.display());
        for (p, t) in repins {
            println!("  {}", p.update.replace("{tag}", t));
        }
        return Ok(());
    };
    if cfg.branching == crate::config::Branching::Dev
        && let Some(v) = m.version()?
        && m.remote_tags()?.contains(&m.tag(&v))
    {
        bail!("member {}: {v} is released; start its next version (release --next) before pinning it", m.name);
    }
    if ui.dry_run {
        return Ok(());
    }
    if !ui.confirm(&format!("Pin {}?", m.name))? {
        bail!("stopped before {}; `release train run --from {}` continues there", m.name, m.name);
    }
    for (p, t) in repins {
        release(m, &["pin", &p.name, t], ui)?;
    }
    Ok(())
}

/// Stop for release notes the member's version lacks: under `--yes` the
/// train ends here; otherwise it waits for them to be written and pushed.
fn wait_for_notes(m: &Member, ui: &Ui) -> Result<()> {
    let v = m.version()?.unwrap_or_default();
    let file = m.cfg.as_ref().map(|c| m.root.join(&c.changelog.file)).unwrap_or_default();
    let resume = format!("`release train run --from {}` continues there", m.name);
    loop {
        if !m.notes()?.is_empty() {
            return Ok(());
        }
        let ask = format!(
            "{}: {v} has no release notes. Say what its re-pins fix in the '## [{v}]' entry of {}, commit and push.",
            m.name,
            file.display()
        );
        if ui.yes {
            bail!("{ask}
Then {resume}.");
        }
        println!("{ask}");
        if !ui.confirm("Written and pushed?")? {
            bail!("stopped for {}'s release notes; {resume}", m.name);
        }
    }
}

/// Every problem that keeps the members `picked` from `level`, as one error
/// listing them all. Products in one repository are checked once.
pub(super) fn check_members(members: &[Member], picked: &[usize], level: Strictness, what: &str) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    let mut problems = Vec::new();
    for &i in picked {
        let m = &members[i];
        let top = sh::capture("git", &["-C", sh::path_str(&m.root)?, "rev-parse", "--show-toplevel"])?;
        if seen.contains(&top) {
            continue;
        }
        seen.push(top.clone());
        for p in git::checkout_problems(Path::new(&top), level)? {
            problems.push(format!("  {}: {p}", m.name));
        }
    }
    if !problems.is_empty() {
        bail!("{what}:\n{}", problems.join("\n"));
    }
    Ok(())
}

/// The tag a pin to the member `u` is to name. `cut`: what the run released
/// (or pre-released) so far. With `pre`, an upstream whose version is not
/// released but has a pre-release (cut before, e.g. ahead of `--from`) is
/// pinned at that `-pre`. Otherwise its newest final release; the normal run
/// refuses to go back from a pin to a `-pre` that has no release to that
/// older release.
fn target(
    members: &[Member],
    m: &Member,
    p: &PinCfg,
    u: usize,
    cut: &BTreeMap<usize, String>,
    pre: bool,
) -> Result<Option<String>> {
    if let Some(t) = cut.get(&u) {
        return Ok(Some(t.clone()));
    }
    let up = &members[u];
    if pre
        && let Some(v) = up.version()?
        && !up.remote_tags()?.contains(&up.tag(&v))
        && up.pre_commit(&v)?.is_some()
    {
        return Ok(Some(format!("{}-pre", up.tag(&v))));
    }
    let fin = pins::upstream(p)?.final_tag;
    if !pre {
        let have = pins::pinned(&m.root, p)?;
        let have_v = pins::version_of(&have, &p.tag_prefix);
        let fin_v = fin.as_deref().and_then(|f| pins::version_of(f, &p.tag_prefix));
        if pins::is_pre(&have) && have_v.is_some() && (fin_v.is_none() || fin_v < have_v) {
            bail!(
                "member {}: pin {} is on {have}, which has no release; release {} in the train first",
                m.name,
                p.name,
                up.name
            );
        }
    }
    Ok(fin)
}

/// `release train run`; with `pre`, pre-releases only (`release train run --pre`).
pub fn run(
    file: &Path,
    ui: &Ui,
    pre: bool,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
    pin_only: &[String],
) -> Result<()> {
    let (members, groups) = load_all(file)?;
    let picked = select(&members, &groups, file, from, only, skip)?;
    let only = &expand(only, &members, &groups, file)?;
    let skip = &expand(skip, &members, &groups, file)?;
    let pin_only = &expand(pin_only, &members, &groups, file)?;
    // Pre-flight: what the train may commit, push or release is clean and
    // pushed, before it changes anything.
    let releasing: Vec<usize> = picked.iter().copied().filter(|&i| members[i].cfg.is_some()).collect();
    check_members(&members, &releasing, Strictness::Pushed, "the train does not start; not clean and pushed")?;
    let ordered = order(&members)?;
    let start = from.map_or(0, |f| {
        ordered
            .iter()
            .position(|&i| members[i].name == f)
            .unwrap_or(0)
    });
    // The tag each member released (with `pre`: pre-released) in this run
    // (under --dry-run: would release).
    let mut released: BTreeMap<usize, String> = BTreeMap::new();
    // Under --dry-run, the members that would be cut: their tags do not move yet.
    let mut dry_cut: Vec<usize> = Vec::new();
    let mut next_candidates = Vec::new();
    for &i in &ordered[start..] {
        let m = &members[i];
        if (!only.is_empty() && !only.contains(&m.name)) || skip.contains(&m.name) {
            println!("— {}: left out", m.name);
            continue;
        }
        if pre && m.cfg.is_none() {
            // It publishes by its own procedure (a website): never onto pre-releases.
            println!("— {}: no release of its own, left out of a pre-release train", m.name);
            continue;
        }
        println!("\n=== {} ===", m.name);
        // What to pin: the upstreams in the train, at their newest release
        // (with `pre`: pre-release). A `-pre` moves when it is re-cut: the pin
        // must name its commit of now, not only its name.
        let mut repins = Vec::new();
        for p in &m.pins {
            let Some(u) = upstream_of(&members, p) else {
                continue;
            };
            if let Some(t) = target(&members, m, p, u, &released, pre)? {
                let stale = if pre && pins::is_pre(&t) {
                    dry_cut.contains(&u) || !pins::is_current(&m.root, p, &t)?
                } else {
                    pins::pinned(&m.root, p)? != t
                };
                if stale {
                    repins.push((p, t));
                }
            }
        }
        if pin_only.contains(&m.name) {
            pin_member(m, &repins, ui)?;
            continue;
        }
        let version = m.version()?;
        let tags = if m.cfg.is_some() {
            m.remote_tags()?
        } else {
            Vec::new()
        };
        let is_released = version.as_ref().is_some_and(|v| tags.contains(&m.tag(v)));
        // Unreleased, but nothing in it since the last release: an empty
        // version `--next` opened (a -pre of it does not count as work).
        let has_work =
            m.cfg.is_some() && !is_released && m.commits_since(m.last_final(&tags).as_deref())? > 0;
        // Released, but what its pins write changed since: another member
        // re-pinned a library they share (vendored beside both products).
        let repinned_by_another = match (&version, is_released) {
            (Some(v), true) => m.pins_changed_since(&m.tag(v))?,
            _ => false,
        };
        // With `pre`: already pre-released as it is (a run that stopped later).
        let pre_current = pre
            && repins.is_empty()
            && !is_released
            && match &version {
                Some(v) => m.pre_at_head(v)?,
                None => false,
            };
        if pre_current {
            let tag = format!("{}-pre", m.tag(version.as_deref().unwrap_or_default()));
            println!("{}: nothing to do (pre-released at HEAD as {tag})", m.name);
            released.insert(i, tag);
            continue;
        }
        if repins.is_empty() && !has_work && !repinned_by_another {
            let why = if is_released {
                " (released, its pins current)"
            } else if m.cfg.is_some() {
                " (no changes since its last release)"
            } else {
                ""
            };
            println!("{}: nothing to do{why}", m.name);
            continue;
        }
        let mut plan = Vec::new();
        if is_released {
            plan.push("start its next version (release --next)".to_string());
        }
        plan.extend(repins.iter().map(|(p, t)| format!("pin {} to {t}", p.name)));
        if repinned_by_another && repins.is_empty() {
            plan.push("(its pins changed since its release)".to_string());
        }
        if m.cfg.is_some() {
            plan.push(if pre { "release (pre-release)" } else { "release --rc, then release --release" }.to_string());
        }
        println!("{}: {}", m.name, plan.join("; "));
        // A new version opened for a re-pin has no release notes: what the
        // re-pin fixes is for a person to write, not the train.
        let notes_missing = m.cfg.is_some() && (is_released || m.notes()?.is_empty());
        if notes_missing {
            println!(
                "{}: warning: {} has no release notes yet; the train stops for them before `release{}`",
                m.name,
                if is_released { "the next version".to_string() } else { version.clone().unwrap_or_default() },
                if pre { "" } else { " --rc" }
            );
        }
        if m.cfg.is_none() {
            // Without a release of its own (a website) the member's publishing
            // is its own procedure: the train names the re-pins, never runs them.
            println!("{}: not changed by the train; by hand, in {}:", m.name, m.root.display());
            for (p, t) in &repins {
                println!("  {}", p.update.replace("{tag}", t));
            }
            continue;
        }
        if ui.dry_run {
            if let Some(v) = &version {
                let tag = if is_released { format!("{}v<next of {v}>", m.tag_prefix) } else { m.tag(v) };
                released.insert(i, if pre { format!("{tag}-pre") } else { tag });
                dry_cut.push(i);
            }
            continue;
        }
        if !ui.confirm(&format!("Go on with {}?", m.name))? {
            bail!(
                "stopped before {}; `release train run{} --from {}` continues there",
                m.name,
                if pre { " --pre" } else { "" },
                m.name
            );
        }
        if is_released {
            release(m, &["--next"], ui)?;
        }
        for (p, t) in &repins {
            release(m, &["pin", &p.name, t], ui)?;
        }
        if notes_missing {
            wait_for_notes(m, ui)?;
        }
        let v = m.version()?.unwrap_or_default();
        if pre {
            // A re-pin that found its -pre unmoved commits nothing: then a
            // pre-release at HEAD is still the one to keep.
            if m.pre_at_head(&v)? {
                println!("{}: pre-released at HEAD already", m.name);
            } else {
                release(m, &[], ui)?;
            }
            released.insert(i, format!("{}-pre", m.tag(&v)));
            continue;
        }
        release(m, &["--rc"], ui)?;
        release(m, &["--release"], ui)?;
        released.insert(i, m.tag(&v));
        if m.cfg
            .as_ref()
            .is_some_and(|c| c.branching == crate::config::Branching::Dev)
        {
            next_candidates.push(i);
        }
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was changed.");
        return Ok(());
    }
    let list: Vec<&str> = released.values().map(String::as_str).collect();
    println!(
        "\nTrain done. {}: {}",
        if pre { "Pre-released" } else { "Released" },
        if list.is_empty() {
            "nothing".to_string()
        } else {
            list.join(", ")
        }
    );
    for i in next_candidates {
        let m = &members[i];
        // Starting a new version is its own decision: --yes answers the
        // releases' questions, not this one.
        if ui.yes {
            println!("Not started under --yes: release -C {} --next", m.root.display());
            continue;
        }
        if ui.confirm(&format!(
            "Start {}'s next version (release --next)?",
            m.name
        ))? {
            release(m, &["--next"], ui)?;
        }
    }
    Ok(())
}
