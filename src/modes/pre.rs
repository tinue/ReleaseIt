//! `release` / `release --rc`: build per config and publish (or update) the
//! GitHub pre-release under the disposable "vX.Y.Z-pre" tag. Re-cut as often
//! as you like while iterating.
//!
//! Plain `release` never touches the CHANGELOG, so more entries can follow.
//! `--rc` first stamps today's date on the version's open CHANGELOG header
//! (commit + push) — this happens once; a real date is never overwritten.

use crate::build::{self, Phase};
use crate::changelog;
use crate::config::{Branching, BuildStep};
use crate::ctx::Ctx;
use crate::git::{self, StashGuard};
use crate::ui;
use crate::{appstore, gh, install, sh};
use anyhow::{Context, Result, bail};

pub fn run(ctx: &Ctx, rc: bool) -> Result<()> {
    gh::require()?;
    let branch = git::current_branch()?;
    git::require_release_branch(ctx, &branch, "A pre-release")?;
    let _stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;
    let upstream = git::upstream(&branch)?;

    // Checked before the --rc date stamp (which commits + pushes) so an empty
    // or missing section aborts before anything is mutated or pushed.
    require_notes(ctx)?;
    // A release candidate is what gets released: never against a pre-release.
    crate::pins::guard(&ctx.root, &ctx.cfg.pins, rc)?;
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
    ctx.require_confirm(&format!(
        "Push tag '{}' at {}, build, and publish a {kind}?",
        ctx.pre_tag,
        git::short(&git::head()?)
    ))?;

    let since = (chrono::Utc::now() - chrono::Duration::seconds(30)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    // -f: the -pre tag is disposable and moves to the latest pre-release commit.
    ctx.run("git", &["tag", "-f", &ctx.pre_tag])?;
    ctx.run("git", &["push", "-f", "origin", &ctx.pre_tag])?;
    build_and_publish(ctx, Phase::Pre { since: &since })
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
        [] => bail!("--attach finishes a CI build, but this config has no github-dispatch or github-tag-push step."),
        many => bail!("--attach takes the run of one CI build step; this config has {}.", many.len()),
    };
    let tag_sha = git::remote_tag_commit(&ctx.pre_tag)?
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
    if run.event != step.event {
        bail!(
            "CI run {run_id} ({}) was started by '{}', but the {} step expects '{}'.",
            run.workflow_name,
            run.event,
            step.workflow,
            step.event
        );
    }

    // Local steps and extra assets build from this checkout: it must be the
    // tagged commit.
    let builds_locally = !ctx.cfg.release.extra_assets.is_empty()
        || ctx.cfg.build.iter().any(|s| s.ci().is_none());
    let _stash = if builds_locally {
        let stash = StashGuard::acquire(ctx)?;
        git::require_clean_index()?;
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
        Some(stash)
    } else {
        None
    };

    println!("{} {}  (pre-release tag: {})", ctx.cfg.name, ctx.version, ctx.pre_tag);
    println!("CI run {run_id}: {} at {}, {}  {}", run.workflow_name, git::short(&run.head_sha), run.status, run.url);
    show_plan(ctx)?;
    ctx.require_confirm(&format!(
        "Finish pre-release '{}' at {} with CI run {run_id}?",
        ctx.pre_tag,
        git::short(&tag_sha)
    ))?;
    build_and_publish(ctx, Phase::Attach(run_id))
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

/// Build, publish what the build produced, install it here, run `post_release`.
fn build_and_publish(ctx: &Ctx, phase: Phase) -> Result<()> {
    if ctx.dry_run {
        println!("Done.  [dry-run] No build, nothing published.");
        return super::post_release(ctx);
    }
    let work = tempfile::tempdir()?;
    let work = work.path();
    let assets = build::run(ctx, phase, work)?;

    // With no assets of its own, a github-tag-push workflow published it.
    let ci_publishes = ctx.cfg.build.iter().any(|s| matches!(s, BuildStep::GithubTagPush { .. }));
    if !(assets.is_empty() && ci_publishes) {
        let paths: Vec<&str> = assets.iter().map(|p| sh::path_str(p)).collect::<Result<_>>()?;
        gh::publish_pre(ctx, &paths)?;
    }
    let r = gh::view(&ctx.pre_tag)
        .with_context(|| format!("the build finished but there is no GitHub release '{}'", ctx.pre_tag))?;
    println!("Done.  Pre-release {}: {}  ({} assets)", ctx.pre_tag, r.url, r.assets.len());
    // What this run built; only a release CI published itself is installed
    // from its assets.
    let published = if assets.is_empty() { r.asset_names() } else { Vec::new() };
    install::run(ctx, &assets, &published, work)?;   // a failed install only warns
    super::post_release(ctx)
}

fn stamp_changelog_date(ctx: &Ctx) -> Result<()> {
    let text = ctx.changelog_text()?;
    let today = chrono::Local::now().format("%Y-%m-%d").to_string();
    let Some(new) = changelog::stamp_date(&text, &ctx.version, &ctx.cfg.changelog.wip_marker, &today) else {
        return Ok(()); // already dated
    };
    println!("Setting {} release date for {} to {today}…", ctx.cfg.changelog.file.display(), ctx.version);
    ctx.commit_changelog(&new, "release date", &format!("Set {} release date to {today}", ctx.version))
}
