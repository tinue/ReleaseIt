//! `release` / `release --rc`: build per config and publish (or update) the
//! GitHub pre-release under the disposable "vX.Y.Z-pre" tag. Re-cut as often
//! as you like while iterating.
//!
//! Plain `release` never touches the CHANGELOG, so more entries can follow.
//! `--rc` first stamps today's date on the version's open CHANGELOG header
//! (commit + push) — this happens once; a real date is never overwritten.
//! It refuses while the tag `simplified` is not current.

use crate::build::{self, Phase};
use crate::changelog;
use crate::config::{Branching, BuildStep};
use crate::ctx::Ctx;
use crate::git::{self, StashGuard};
use crate::state::{Pre, date_subject};
use crate::ui;
use crate::{appstore, gh, install, sh, simplified};
use anyhow::{Context, Result, bail};

/// The options of `--rc`.
#[derive(Clone, Copy)]
pub struct Candidate {
    /// The release train makes a candidate whose upstreams are candidates
    /// too; `--release` still refuses it until it is re-pinned.
    pub pre_pins: bool,
    /// Move the tag `simplified` here instead of requiring it to be current.
    pub mark_simplified: bool,
}

/// `candidate`: a release candidate (`--rc`), not a plain pre-release.
pub fn run(ctx: &Ctx, candidate: Option<Candidate>) -> Result<()> {
    let rc = candidate.is_some();
    let mark = candidate.is_some_and(|c| c.mark_simplified);
    if ctx.cfg.publishes() {
        gh::require()?;
    }
    let branch = git::current_branch()?;
    git::require_release_branch(ctx, &branch, "A pre-release")?;
    let project = ctx.project();
    let tags = project.remote_tags()?;
    let phase = project.phase(&tags)?;
    if !super::has_work(ctx, phase, &tags)? {
        return Ok(());
    }
    super::refuse_promoting(ctx, phase)?;
    if let Some(why) = ctx.cfg.unbuildable() {
        bail!("{why}.");
    }
    // A release candidate is what gets released: never against a pre-release.
    crate::pins::guard(&ctx.root, &ctx.cfg.pins, candidate.is_some_and(|c| !c.pre_pins))?;
    // --rc on an open entry makes a new commit: whatever was built is not it.
    let open = changelog::is_open(&ctx.changelog_text()?, &ctx.version, &ctx.cfg.changelog.wip_marker);
    let pre = if rc && open { Pre::None } else { project.pre(&tags)? };
    if let Pre::Finished(commit) = &pre {
        println!(
            "{} {} is pre-released as it is ({} at {}); nothing to do. To build it again, commit something first.",
            ctx.cfg.name,
            ctx.version,
            ctx.pre_tag,
            git::short(commit)
        );
        return Ok(());
    }
    if rc
        && !mark
        && let Some(why) = simplified::problem(&ctx.root)?
    {
        bail!("no release candidate: {}.\n  {}", simplified::refusal(&why), simplified::remedy("release --rc"));
    }
    if let Pre::Unfinished(commit) = &pre
        && can_resume(ctx, commit)?
    {
        return resume(ctx, commit, mark);
    }
    let _stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;
    let upstream = git::upstream(&branch)?;

    if rc {
        stamp_changelog_date(ctx)?;
    }
    git::require_in_sync(&branch, &upstream)?;
    if ctx.cfg.branching == Branching::Dev {
        git::require_ff_into_main(ctx, &branch)?;
    }

    println!("{} {}  (pre-release tag: {})", ctx.cfg.name, ctx.version, ctx.pre_tag);
    for c in &ctx.cfg.checks {
        ctx.shell(c)?;
    }

    // GitHub only dispatches a workflow whose file is on the default branch
    // (`gh workflow run` gets a 404 otherwise). Catch that before the tag push.
    for step in &ctx.cfg.build {
        if let BuildStep::GithubDispatch { workflow, .. } = step
            && !sh::succeeds("gh", &["workflow", "view", workflow])
        {
            bail!(
                "GitHub can't dispatch {workflow}: it isn't on the default branch '{}' yet.\n  \
                 GitHub only runs workflow_dispatch workflows whose file exists there; commit it to {} first.",
                ctx.cfg.main_branch,
                ctx.cfg.main_branch
            );
        }
    }

    if let Some(app) = &ctx.cfg.appstore {
        appstore::whatsnew::publish(ctx, app, &ctx.appstore_notes()?)?;
    }

    show_plan(ctx)?;
    let kind = if rc { "release candidate" } else { "pre-release (CHANGELOG entry stays open)" };
    let at = git::short(&git::head()?).to_string();
    ctx.require_confirm(&if ctx.cfg.publishes() {
        format!("Push tag '{}' at {at}, build, and publish a {kind}?", ctx.pre_tag)
    } else {
        format!("Push tag '{}' at {at} as a {kind}?", ctx.pre_tag)
    })?;

    if mark {
        simplified::mark(ctx)?;
    }
    let since = just_now();
    // -f: the -pre tag is disposable and moves to the latest pre-release commit.
    ctx.run("git", &["tag", "-f", &ctx.pre_tag])?;
    ctx.run("git", &["push", "-f", "origin", &ctx.pre_tag])?;
    build_and_publish(ctx, Phase::Pre { since: &since }, &git::head()?)
}

/// Half a minute ago, as GitHub writes times: runs started from now on.
fn just_now() -> String {
    (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Whether the pre-release at `commit`, begun and not finished, can be gone on
/// with: CI builds it. What is built here only is simply built again, as is
/// what would need another commit checked out.
fn can_resume(ctx: &Ctx, commit: &str) -> Result<bool> {
    let ci = ctx.cfg.build.iter().any(|s| s.ci().is_some());
    Ok(ci && (!builds_locally(ctx) || git::head()? == commit))
}

fn builds_locally(ctx: &Ctx) -> bool {
    !ctx.cfg.release.extra_assets.is_empty() || ctx.cfg.build.iter().any(|s| s.ci().is_none())
}

/// What is built here is built from a clean checkout; CI needs none.
fn stash_for_local_build(ctx: &Ctx) -> Result<Option<StashGuard>> {
    if !builds_locally(ctx) {
        return Ok(None);
    }
    let stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;
    Ok(Some(stash))
}

/// Finish the pre-release at `commit` an earlier `release` began: the tag is
/// not moved and the checks, which it passed, don't run again.
fn resume(ctx: &Ctx, commit: &str, mark: bool) -> Result<()> {
    let _stash = stash_for_local_build(ctx)?;
    println!("{} {}  (pre-release tag: {})", ctx.cfg.name, ctx.version, ctx.pre_tag);
    show_plan(ctx)?;
    ctx.require_confirm(&format!(
        "'{}' at {} was begun but not finished. Go on with it?",
        ctx.pre_tag,
        git::short(commit)
    ))?;
    if mark {
        simplified::mark(ctx)?;
    }
    build_and_publish(ctx, Phase::Resume { sha: commit, since: &just_now() }, commit)
}

/// `release --attach <run>`: finish a pre-release whose CI run was started
/// already (by a `release` that stopped while waiting for it): wait for that
/// run, collect its artifacts, run the local build steps, and publish. The
/// -pre tag is not moved, nothing is dispatched and the checks don't run
/// again.
pub fn attach(ctx: &Ctx, run_id: u64) -> Result<()> {
    gh::require()?;
    require_notes(ctx)?;
    let step = match ctx.cfg.build.iter().filter_map(BuildStep::ci).collect::<Vec<_>>().as_slice() {
        [one] => *one,
        [] => bail!("--attach finishes a CI build, but this config has no github-dispatch step."),
        many => bail!("--attach takes the run of one CI build step; this config has {}.", many.len()),
    };
    let tag_sha = ctx
        .project()
        .remote_tags()?
        .remove(&ctx.pre_tag)
        .with_context(|| format!("origin has no tag {}: start the pre-release with `release`.", ctx.pre_tag))?;
    let run = gh::run_info(run_id)?;
    if run.head_sha != tag_sha {
        bail!(
            "CI run {run_id} built commit {}, but {} is at {}: it is not this pre-release's build.\n  \
             Re-cut the pre-release with `release`.",
            git::short(&run.head_sha),
            ctx.pre_tag,
            git::short(&tag_sha)
        );
    }
    if run.event != "workflow_dispatch" {
        bail!(
            "CI run {run_id} ({}) was started by '{}', but the {} step is dispatched.",
            run.workflow_name,
            run.event,
            step.workflow
        );
    }

    // Local steps and extra assets build from this checkout: it must be the
    // tagged commit.
    let stash = stash_for_local_build(ctx)?;
    if stash.is_some() {
        let head = git::head()?;
        if head != tag_sha {
            bail!(
                "the local build steps build this checkout ({}), but {} is at {}.\n  \
                 Check out that commit first:  git checkout {}",
                git::short(&head),
                ctx.pre_tag,
                git::short(&tag_sha),
                git::short(&tag_sha)
            );
        }
    }

    println!("{} {}  (pre-release tag: {})", ctx.cfg.name, ctx.version, ctx.pre_tag);
    println!("CI run {run_id}: {} at {}, {}  {}", run.workflow_name, git::short(&run.head_sha), run.status, run.url);
    show_plan(ctx)?;
    ctx.require_confirm(&format!(
        "Finish pre-release '{}' at {} with CI run {run_id}?",
        ctx.pre_tag,
        git::short(&tag_sha)
    ))?;
    build_and_publish(ctx, Phase::Attach(run_id), &tag_sha)
}

fn require_notes(ctx: &Ctx) -> Result<()> {
    if ctx.notes()?.is_empty() {
        bail!(
            "no '## [{}]' entry (or an empty one) in {}. Add one before releasing.",
            ctx.version,
            ctx.cfg.changelog.file.display()
        );
    }
    Ok(())
}

/// The release notes and the build plan, before the confirmation.
fn show_plan(ctx: &Ctx) -> Result<()> {
    ui::boxed(
        &format!("Release notes for {} (from {})", ctx.pre_tag, ctx.cfg.changelog.file.display()),
        &ctx.release_notes()?,
    );
    println!("Build plan:");
    for line in build::describe(ctx).into_iter().chain(install::describe(ctx)) {
        println!("  • {line}");
    }
    Ok(())
}

/// Build `commit`, publish what the build produced, install it here, run `post_release`.
fn build_and_publish(ctx: &Ctx, phase: Phase, commit: &str) -> Result<()> {
    if ctx.dry_run {
        println!("Done.  [dry-run] No build, nothing published.");
        return super::post_release(ctx);
    }
    if !ctx.cfg.publishes() {
        println!("Done.  Pre-release {}: tag only, not published.", ctx.pre_tag);
        return super::post_release(ctx);
    }
    let work = tempfile::tempdir()?;
    let work = work.path();
    let assets = build::run(ctx, phase, work)?;
    let paths: Vec<&str> = assets.iter().map(|p| sh::path_str(p)).collect::<Result<_>>()?;
    gh::publish_pre(ctx, &paths)?;
    gh::finish_pre(ctx, commit)?;
    let r = gh::view(&ctx.pre_tag)?
        .with_context(|| format!("the build finished but there is no GitHub release '{}'", ctx.pre_tag))?;
    println!("Done.  Pre-release {}: {}  ({} assets)", ctx.pre_tag, r.url, r.assets.len());
    install::run(ctx, &assets, work)?; // a failed install only warns
    super::post_release(ctx)
}

fn stamp_changelog_date(ctx: &Ctx) -> Result<()> {
    let text = ctx.changelog_text()?;
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let Some(new) = changelog::stamp_date(&text, &ctx.version, &ctx.cfg.changelog.wip_marker, &today) else {
        return Ok(()); // already dated
    };
    println!("Setting {} release date for {} to {today}…", ctx.cfg.changelog.file.display(), ctx.version);
    ctx.commit_changelog(&new, "release date", &date_subject(&ctx.version, &today))
}
