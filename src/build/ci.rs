//! GitHub Actions build steps.
//!
//! `github-dispatch`: the workflow is workflow_dispatch-only with no publish
//! job; we trigger it against the -pre tag, wait, download its artifacts and
//! hand them back as assets. Each artifact is one complete, directly runnable
//! file (.AppImage, signed/notarized/stapled .dmg, installer .exe) — copied
//! and renamed, never zipped (zipping a .dmg would strip its stapled ticket).

use crate::config::CiStep;
use crate::ctx::Ctx;
use crate::{gh, git, sh};
use anyhow::{Result, bail};
use std::path::{Path, PathBuf};

/// A CI step whose run is going on.
pub struct Pending<'a> {
    step: CiStep<'a>,
    run: Run,
}

enum Run {
    /// The run's ID: the one `gh workflow run` reported starting, or the one
    /// `release --attach` names.
    Known(u64),
    /// Not known: the run for commit `sha` started at or after `since`.
    Find { sha: String, since: String },
}

/// Dispatch `step` for the -pre tag at commit `sha`. Recent `gh` prints the URL of the run
/// it dispatched; we keep its ID so `finish` waits on that run instead of
/// searching for it by commit.
pub fn start<'a>(ctx: &Ctx, step: CiStep<'a>, sha: &str, since: &str) -> Result<Pending<'a>> {
    println!("Triggering {} at {} (commit {})…", step.workflow, ctx.pre_tag, git::short(sha));
    let out = ctx.run_output("gh", &["workflow", "run", step.workflow, "--ref", &ctx.pre_tag])?;
    let run = match gh::dispatched_run_id(&out) {
        Some(id) => Run::Known(id),
        None => Run::Find { sha: sha.to_owned(), since: since.to_owned() },
    };
    Ok(Pending { step, run })
}

/// Go on with `step`'s run for the -pre tag at commit `sha`, started by an
/// earlier `release`; start one if there is none, or none that can succeed.
pub fn resume<'a>(ctx: &Ctx, step: CiStep<'a>, sha: &str, since: &str) -> Result<Pending<'a>> {
    println!("Looking for the {} run of {} (commit {})…", step.workflow, ctx.pre_tag, git::short(sha));
    match gh::existing_run(step.workflow, &ctx.pre_tag, sha) {
        Some(id) if gh::revive(id) => Ok(Pending { step, run: Run::Known(id) }),
        Some(id) => {
            println!("CI run {id} cannot be used any more.");
            start(ctx, step, sha, since)
        }
        None => start(ctx, step, sha, since),
    }
}

/// `release --attach`: `step`'s run is `run_id`, started earlier.
pub fn attach(step: CiStep<'_>, run_id: u64) -> Pending<'_> {
    Pending { step, run: Run::Known(run_id) }
}

/// Wait for the run of `p` and collect its artifacts.
pub fn finish(ctx: &Ctx, p: Pending, work: &Path, assets_dir: &Path) -> Result<Vec<PathBuf>> {
    let workflow = p.step.workflow;
    let run_id = match p.run {
        Run::Known(id) => {
            println!("Waiting for {workflow} run {id} to finish…");
            id
        }
        Run::Find { sha, since } => {
            println!("Waiting for the {workflow} run to appear…");
            let id = gh::find_run(workflow, &sha, &since)?;
            println!("Found run {id} — waiting for it to finish…");
            id
        }
    };
    let reruns = gh::Reruns { count: p.step.reruns, never_in: p.step.no_rerun_steps };
    gh::watch(run_id, &ctx.pre_tag, reruns)?;

    println!("Downloading artifacts from run {run_id}…");
    gh::download(run_id, work)?;
    let mut out = Vec::new();
    for a in p.step.artifacts {
        let dir = work.join(&a.artifact);
        if !dir.is_dir() {
            bail!("expected artifact '{}' not found in run {run_id}", a.artifact);
        }
        let matches = sh::glob(&dir.join(&a.file))?;
        let [src] = matches.as_slice() else {
            bail!("artifact '{}': '{}' matched {} files, expected exactly 1", a.artifact, a.file, matches.len());
        };
        let own_name = || src.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let name = a.name.clone().unwrap_or_else(own_name);
        let dest = assets_dir.join(&name);
        std::fs::copy(src, &dest)?;
        if a.executable {
            sh::make_executable(&dest)?;
        }
        println!("  packaged {name}");
        out.push(dest);
    }
    Ok(out)
}
