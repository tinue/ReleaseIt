//! `release --release`: squash-merge the dev branch onto main as one commit,
//! tag "vX.Y.Z" there, and retarget the "vX.Y.Z-pre" GitHub release onto that
//! tag in place (`gh release edit --tag`) — same release object, same
//! already-uploaded assets, no rebuild, no download/re-upload; the same thing
//! GitHub's own "promote to release" does.
//!
//! With `branching: trunk` there is no merge: the real tag goes on the commit
//! the pre-release was built from (its -pre tag), on main or a maintenance
//! branch, however far that branch has moved on since.
//!
//! With `publish: none` there is no GitHub release: the final tag is the
//! release, and the -pre tag is removed.
//!
//! Known, accepted quirk: binaries that embed a git-describe build id still
//! show "vX.Y.Z-pre", since promotion preserves the assets.

use crate::changelog;
use crate::config::Branching;
use crate::ctx::Ctx;
use crate::gh;
use crate::git::{self, StashGuard};
use crate::sh;
use crate::state::Phase;
use anyhow::{Context, Result, bail};

pub fn run(ctx: &Ctx) -> Result<()> {
    if ctx.cfg.publishes() {
        gh::require()?;
    }
    let branch = git::current_branch()?;
    git::require_release_branch(ctx, &branch, "--release")?;
    let project = ctx.project();
    let tags = project.remote_tags()?;
    let phase = project.phase(&tags)?;
    if phase == Phase::Released && tags.contains_key(&ctx.pre_tag) {
        println!("{} {} is released; finishing what an interrupted `release --release` left.", ctx.cfg.name, ctx.version);
        remove_pre_tag(ctx);
        return super::post_release(ctx);
    }
    if !super::has_work(ctx, phase, &tags)? {
        return Ok(());
    }
    let _stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;

    let text = ctx.changelog_text()?;
    if changelog::is_open(&text, &ctx.version, &ctx.cfg.changelog.wip_marker) {
        bail!(
            "{}'s {} entry is still open (not dated).\n  Run `release --rc` first to close it and build a release candidate.",
            ctx.cfg.changelog.file.display(),
            ctx.version
        );
    }

    if !ctx.cfg.publishes() {
        return run_unpublished(ctx, &branch, tags.contains_key(&ctx.pre_tag));
    }

    let Some(pre) = gh::view(&ctx.pre_tag)? else {
        bail!("no GitHub pre-release '{}'. Run `release` first.", ctx.pre_tag);
    };
    if !pre.is_prerelease {
        bail!("'{}' exists but is not a pre-release. Nothing to promote.", ctx.pre_tag);
    }
    if pre.assets.is_empty() && !ctx.cfg.build.is_empty() {
        bail!("'{}' has no assets attached. Something went wrong building it.", ctx.pre_tag);
    }
    let promote = format!("Promote {} ({} assets) to {} and publish it", ctx.pre_tag, pre.assets.len(), ctx.tag);
    crate::pins::guard(&ctx.root, &ctx.cfg.pins, true)?;

    if phase == Phase::Promoting {
        check_final_tag(ctx)?;
        ctx.require_confirm(&format!("Tag {} is there, its release is not finished. Publish {} as {}?", ctx.tag, ctx.pre_tag, ctx.tag))?;
    } else if ctx.cfg.branching == Branching::Trunk {
        tag_pre_release_commit(ctx, &promote)?;
    } else {
        squash_merge_and_tag(ctx, &branch, &promote)?;
    }
    retarget_and_verify(ctx, &pre)
}

/// `publish: none`: the final tag is the release.
fn run_unpublished(ctx: &Ctx, branch: &str, has_pre_tag: bool) -> Result<()> {
    if !has_pre_tag {
        bail!("origin has no tag '{}'. Run `release` first.", ctx.pre_tag);
    }
    crate::pins::guard(&ctx.root, &ctx.cfg.pins, true)?;
    let promote = format!("Promote {} to {}", ctx.pre_tag, ctx.tag);
    if ctx.cfg.branching == Branching::Trunk {
        tag_pre_release_commit(ctx, &promote)?;
    } else {
        squash_merge_and_tag(ctx, branch, &promote)?;
    }
    remove_pre_tag(ctx);
    if ctx.dry_run {
        println!("Done.  [dry-run] No changes made.");
    } else {
        println!("Done.  Release {}: tag only, not published.", ctx.tag);
    }
    super::post_release(ctx)
}

/// Origin's -pre tag, which may have moved.
fn fetch_pre_tag(ctx: &Ctx) -> Result<()> {
    ctx.run("git", &["fetch", "origin", "--quiet", &format!("refs/tags/{0}:refs/tags/{0}", ctx.pre_tag), "--force"])
}

/// Trunk: tag the commit the -pre tag points at; nothing is merged.
fn tag_pre_release_commit(ctx: &Ctx, promote: &str) -> Result<()> {
    fetch_pre_tag(ctx)?;
    let commit = sh::capture("git", &["rev-parse", &format!("{}^{{commit}}", ctx.pre_tag)])
        .with_context(|| format!("no tag '{}' to promote", ctx.pre_tag))?;
    ctx.require_confirm(&format!(
        "{promote}: tag {} (the pre-release's commit)?",
        git::short(&commit)
    ))?;
    println!("Tagging {} on {}…", ctx.tag, git::short(&commit));
    tag_and_push(ctx, &commit)
}

/// Put the final tag on `commit` and push it. The tag may be here already,
/// from a run whose push failed, but only on that commit.
fn tag_and_push(ctx: &Ctx, commit: &str) -> Result<()> {
    if git::tag_exists(&ctx.tag) {
        let at = sh::capture("git", &["rev-parse", &format!("{}^{{commit}}", ctx.tag)])?;
        if at != commit {
            bail!("a local tag {} is at {}, not at {}. Delete it if it is a leftover:  git tag -d {0}", ctx.tag, git::short(&at), git::short(commit));
        }
    } else {
        ctx.run("git", &["tag", &ctx.tag, commit])?;
    }
    ctx.run("git", &["push", "origin", &ctx.tag])
}

/// The final tag an interrupted run pushed holds what the pre-release was
/// built from.
fn check_final_tag(ctx: &Ctx) -> Result<()> {
    for t in [&ctx.tag, &ctx.pre_tag] {
        ctx.project().fetch_tag(t)?;
    }
    if git::tree(&ctx.tag)? != git::tree(&ctx.pre_tag)? {
        bail!("tag {} does not hold what {} was built from. Look at both before going on.", ctx.tag, ctx.pre_tag);
    }
    Ok(())
}

/// Dev branches: squash-merge the branch into main and tag that commit.
fn squash_merge_and_tag(ctx: &Ctx, branch: &str, promote: &str) -> Result<()> {
    require_built_tree(ctx, branch)?;
    ctx.require_confirm(&format!(
        "{promote}: squash-merge '{branch}' into {} and tag it?",
        ctx.cfg.main_branch
    ))?;

    let notes = ctx.notes()?;
    let mut msg = format!("Release {}", ctx.tag);
    if !notes.is_empty() {
        msg.push_str("\n\n");
        msg.push_str(&notes);
    }
    let trailer = ctx.cfg.release.commit_trailer.trim();
    if !trailer.is_empty() {
        msg.push_str("\n\n");
        msg.push_str(trailer);
    }

    // `git merge --squash` stages only the tracked diff between the branches;
    // unlike `git add -A` it never sweeps up untracked build output.
    let main = ctx.cfg.main_branch.as_str();
    println!("Squash-merging {branch} into {main}…");
    // Whatever fails from here on, a second run starts from the dev branch.
    let _back = git::BranchGuard::new(ctx, branch);
    git::checkout_main_ff(ctx)?;
    // Under --dry-run the checkout didn't happen.
    let on_main = if ctx.dry_run { format!("origin/{main}") } else { "HEAD".to_string() };
    if git::tree(&on_main)? == git::tree(&ctx.pre_tag)? {
        println!("{main} holds {} already, from an interrupted run.", ctx.version);
    } else {
        ctx.run("git", &["merge", "--squash", branch])?;
        ctx.run("git", &["commit", "-m", &msg])?;
    }
    ctx.run("git", &["push", "origin", main])?;

    println!("Tagging {} on {main}…", ctx.tag);
    tag_and_push(ctx, &if ctx.dry_run { on_main } else { git::head()? })?;
    ctx.run("git", &["checkout", branch])?;
    Ok(())
}

/// What is merged must be what the pre-release was built from: the branch's
/// files equal the -pre tag's. A commit after the last pre-release (even one
/// that leaves the build alone) would otherwise ship unbuilt.
fn require_built_tree(ctx: &Ctx, branch: &str) -> Result<()> {
    fetch_pre_tag(ctx)?;
    let built = git::tree(&ctx.pre_tag).with_context(|| format!("no tag '{}' to promote", ctx.pre_tag))?;
    if git::tree(branch)? != built {
        let changed = sh::capture("git", &["diff", "--stat", &ctx.pre_tag, branch]).unwrap_or_default();
        bail!(
            "'{branch}' has changed since {} was built:\n{changed}\n  \
             Re-cut the release candidate (`release --rc` or `release`) so the release is what was built.",
            ctx.pre_tag
        );
    }
    let pushed = format!("origin/{branch}");
    if !sh::succeeds("git", &["merge-base", "--is-ancestor", &ctx.pre_tag, &pushed]) {
        eprintln!(
            "Warning: the commit {} was built from is not on {pushed}. Once that tag is removed, nothing keeps the commit \
             for projects that pin this build.",
            ctx.pre_tag
        );
    }
    Ok(())
}

fn remove_pre_tag(ctx: &Ctx) {
    println!("Removing the now-orphaned {} tag…", ctx.pre_tag);
    ctx.run_lenient("git", &["push", "origin", "--delete", &ctx.pre_tag]);
    ctx.run_lenient("git", &["tag", "-d", &ctx.pre_tag]);
}

fn retarget_and_verify(ctx: &Ctx, pre: &gh::Release) -> Result<()> {
    let pre_assets = pre.assets.len();
    let notes_file = gh::notes_built(ctx, pre.built_commit().as_deref())?;
    let title = ctx.cfg.title(&ctx.version);
    println!("Retargeting {}'s GitHub release onto {} in place (no re-upload)…", ctx.pre_tag, ctx.tag);
    ctx.run(
        "gh",
        &[
            "release", "edit", &ctx.pre_tag, "--tag", &ctx.tag, "--title", &title,
            "--notes-file", sh::path_str(notes_file.path())?,
            "--prerelease=false", if ctx.cfg.release.latest { "--latest" } else { "--latest=false" },
        ],
    )?;

    remove_pre_tag(ctx);

    if ctx.dry_run {
        println!("Done.  [dry-run] No changes made.");
        return super::post_release(ctx);
    }

    println!("Verifying published release {}…", ctx.tag);
    let r = gh::view(&ctx.tag)?.with_context(|| format!("release {} not found after promotion", ctx.tag))?;
    if r.assets.len() != pre_assets {
        bail!("release {} has {} asset(s), expected {pre_assets} (unchanged from {})", ctx.tag, r.assets.len(), ctx.pre_tag);
    }
    if r.is_draft {
        bail!("release {} is a draft unexpectedly", ctx.tag);
    }
    if r.is_prerelease {
        bail!("release {} is still marked as a pre-release", ctx.tag);
    }
    println!("Done.  Release {}: {}  ({} assets)", ctx.tag, r.url, r.assets.len());
    super::post_release(ctx)
}
