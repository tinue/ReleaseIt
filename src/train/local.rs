//! `release train local`.

use super::file::{load_all, select, upstream_of};
use super::run::check_members;
use crate::git::{self, Strictness};
use crate::sh;
use crate::ui::Ui;
use anyhow::{Context, Result};
use std::path::Path;

/// `release train local`: the members built from their checkouts, upstreams
/// first. A pin's `local` command gets the upstream member's path as
/// `{path}`; pins to projects outside the train have none to get.
pub fn local(
    file: &Path,
    ui: &Ui,
    level: Strictness,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
) -> Result<()> {
    let (members, groups) = load_all(file)?;
    let picked = select(&members, &groups, file, from, only, skip)?;
    if level > Strictness::None {
        let what = if level == Strictness::Pushed { "not clean and pushed" } else { "not clean" };
        check_members(&members, &picked, level, what)?;
        println!("All members {}.", if level == Strictness::Pushed { "clean and pushed" } else { "clean" });
    }
    let mut built = Vec::new();
    for &i in &picked {
        let m = &members[i];
        let mut steps = Vec::new();
        for p in &m.pins {
            if let (Some(cmd), Some(u)) = (&p.local, upstream_of(&members, p)) {
                steps.push(cmd.replace("{path}", &sh::quote(sh::path_str(&members[u].root)?)));
            }
        }
        if let Some(cfg) = &m.cfg {
            steps.extend(cfg.local_build.iter().cloned());
        }
        if steps.is_empty() {
            println!("— {}: nothing to build locally", m.name);
            continue;
        }
        println!("\n=== {} ===", m.name);
        for s in &steps {
            if ui.dry_run {
                println!("[dry-run] in {}: {s}", m.root.display());
            } else {
                println!("$ {s}");
                sh::run_shell_in(&m.root, s).with_context(|| format!("member {}", m.name))?;
            }
        }
        built.push(i);
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was built.");
        return Ok(());
    }
    println!("\nBuilt locally:");
    for i in built {
        let m = &members[i];
        let root = sh::path_str(&m.root)?;
        let head = sh::capture("git", &["-C", root, "rev-parse", "HEAD"])?;
        let dirty = !sh::capture("git", &["-C", root, "status", "--porcelain"])?.is_empty();
        println!("  {:<14} {} {}", m.name, git::short(&head), if dirty { "dirty" } else { "clean" });
    }
    Ok(())
}
