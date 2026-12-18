//! `release train --local`, and `release --local` for one project.

use super::facts;
use super::file::{Train, find, upstream_of};
use super::plan::{Mode, plan};
use crate::config::Config;
use crate::git::{self, Strictness};
use crate::sh;
use crate::ui::Ui;
use anyhow::{Context, Result, bail};
use std::path::Path;

/// `release train --local`: the product it is started in and what that is
/// built on, built from their checkouts, upstreams first, whatever their state:
/// trying a change needs no new version yet.
pub fn local(train: &Train, ui: &Ui, level: Strictness) -> Result<()> {
    train.print_file();
    train.print_reach(false);
    let work = train.worked_on();
    require(train, &work, level)?;
    let mut built = Vec::new();
    for i in work {
        let steps = steps(train, i)?;
        if steps.is_empty() {
            println!("— {}: nothing to build locally", train.members[i].name);
            continue;
        }
        println!("\n=== {} ===", train.members[i].name);
        build(&train.members[i].root, &steps, ui).with_context(|| format!("member {}", train.members[i].name))?;
        built.push(i);
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was built.");
        return Ok(());
    }
    println!("\nBuilt locally:");
    for i in built {
        println!("  {:<14} {}", train.members[i].name, checkout(&train.members[i].root)?);
    }
    // Only a hint: without a connection the build is as good.
    if let Ok(names) = without_version(train)
        && !names.is_empty()
    {
        println!(
            "\nA pre-release train would stop: {} ha{} no version to take what is new (release train --dry-run).",
            names.join(", "),
            if names.len() == 1 { "s" } else { "ve" }
        );
    }
    Ok(())
}

/// `release --local`: the project at `root` built against the checkouts of
/// what it pins, which the train file knows. They are not built.
pub fn local_one(root: &Path, cfg: &Config, ui: &Ui, level: Strictness) -> Result<()> {
    if cfg.local_build.is_empty() {
        bail!("release.yaml has no `local_build`: the commands that build {} here", cfg.name);
    }
    if !cfg.pins.iter().any(|p| p.local.is_some()) {
        require_one(root, &cfg.name, level)?;
        return build(root, &cfg.local_build, ui);
    }
    let train = Train::load(&find(root)?)?;
    train.print_file();
    let here = std::fs::canonicalize(root)?;
    let Some(me) = train.members.iter().position(|m| m.root == here) else {
        bail!("{} does not list {}", train.file.display(), cfg.name);
    };
    require(&train, &[me], level)?;
    for p in &cfg.pins {
        match upstream_of(&train.members, p) {
            Some(u) => {
                let up = &train.members[u];
                println!("  {:<14} {}  {}", up.name, checkout(&up.root)?, up.root.display());
            }
            None => println!("  {:<14} as pinned: it is not in the train", p.name),
        }
    }
    build(root, &steps(&train, me)?, ui)
}

/// A member's local build: each pin's `local` command with the upstream
/// member's path as `{path}` (a project outside the train has none to give),
/// then `local_build`.
fn steps(train: &Train, i: usize) -> Result<Vec<String>> {
    let m = &train.members[i];
    let mut steps = Vec::new();
    for p in &m.pins {
        if let (Some(cmd), Some(u)) = (&p.local, upstream_of(&train.members, p)) {
            steps.push(cmd.replace("{path}", &sh::quote(sh::path_str(&train.members[u].root)?)));
        }
    }
    if let Some(cfg) = &m.cfg {
        steps.extend(cfg.local_build.iter().cloned());
    }
    Ok(steps)
}

fn build(root: &Path, steps: &[String], ui: &Ui) -> Result<()> {
    for s in steps {
        if ui.dry_run {
            println!("[dry-run] in {}: {s}", root.display());
        } else {
            println!("$ {s}");
            sh::run_shell_in(root, s)?;
        }
    }
    Ok(())
}

/// "a3a22f6 clean" of the checkout at `root`.
fn checkout(root: &Path) -> Result<String> {
    let head = git::capture_in(root, &["rev-parse", "HEAD"])?;
    let clean = git::checkout(root, Strictness::Clean)?.dirty.is_empty();
    Ok(format!("{} {}", git::short(&head), if clean { "clean" } else { "dirty" }))
}

fn wanted(level: Strictness) -> &'static str {
    if level == Strictness::Pushed { "clean and pushed" } else { "clean" }
}

fn require(train: &Train, work: &[usize], level: Strictness) -> Result<()> {
    if level > Strictness::None {
        check_members(train, work, level)?;
        println!("The checkouts are {}.", wanted(level));
    }
    Ok(())
}

/// Every problem that keeps the members `work` from `level`, as one error
/// listing them all. Products in one repository are checked once.
fn check_members(train: &Train, work: &[usize], level: Strictness) -> Result<()> {
    let mut seen: Vec<&str> = Vec::new();
    let mut problems = Vec::new();
    for &i in work {
        let m = &train.members[i];
        if seen.contains(&m.top.as_str()) {
            continue;
        }
        seen.push(&m.top);
        problems.extend(git::checkout_problems(Path::new(&m.top), level)?.iter().map(|p| format!("  {}: {p}", m.name)));
    }
    if !problems.is_empty() {
        bail!("not {}:\n{}", wanted(level), problems.join("\n"));
    }
    Ok(())
}

fn require_one(root: &Path, name: &str, level: Strictness) -> Result<()> {
    let problems = git::checkout_problems(root, level)?;
    if !problems.is_empty() {
        bail!("{name} is not {}:\n  {}", wanted(level), problems.join("\n  "));
    }
    Ok(())
}

/// The members a pre-release train would stop for, as they have no version.
fn without_version(train: &Train) -> Result<Vec<String>> {
    let facts = facts::collect(&train.members)?;
    Ok(plan(&facts, Mode::Pre, &train.selection()).no_version.iter().map(|&i| facts[i].name.clone()).collect())
}
