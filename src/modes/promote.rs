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
//! Known, accepted quirk: binaries that embed a git-describe build id still
//! show "vX.Y.Z-pre", since promotion preserves the assets.

use crate::changelog;
use crate::config::Branching;
use crate::ctx::Ctx;
use crate::gh;
use crate::git::{self, StashGuard};
use crate::sh;
use anyhow::{Context, Result, bail};

pub fn run(ctx: &Ctx) -> Result<()> {
    gh::require()?;
    let branch = git::current_branch()?;
    git::require_release_branch(ctx, &branch, "--release")?;
    if !super::has_work(ctx)? {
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

    let Some(pre) = gh::view(&ctx.pre_tag)? else {
        bail!("no GitHub pre-release '{}'. Run `release` first.", ctx.pre_tag);
    };
    if !pre.is_prerelease {
        bail!("'{}' exists but is not a pre-release. Nothing to promote.", ctx.pre_tag);
    }
    if pre.assets.is_empty() && !ctx.cfg.build.is_empty() {
        bail!("'{}' has no assets attached. Something went wrong building it.", ctx.pre_tag);
    }
    let pre_assets = pre.assets.len();
    crate::pins::guard(&ctx.root, &ctx.cfg.pins, true)?;

    if ctx.cfg.branching == Branching::Trunk {
        tag_pre_release_commit(ctx, pre_assets)?;
    } else {
        squash_merge_and_tag(ctx, &branch, pre_assets)?;
    }
    retarget_and_verify(ctx, pre_assets)
}

/// Trunk: tag the commit the -pre tag points at; nothing is merged.
fn tag_pre_release_commit(ctx: &Ctx, pre_assets: usize) -> Result<()> {
    ctx.run("git", &["fetch", "origin", "--quiet", &format!("refs/tags/{0}:refs/tags/{0}", ctx.pre_tag), "--force"])?;
    let commit = sh::capture("git", &["rev-parse", &format!("{}^{{commit}}", ctx.pre_tag)])
        .with_context(|| format!("no tag '{}' to promote", ctx.pre_tag))?;
    ctx.require_confirm(&format!(
        "Promote {} ({pre_assets} assets) to {}: tag {} (the pre-release's commit), publish?",
        ctx.pre_tag, ctx.tag, git::short(&commit)
    ))?;
    println!("Tagging {} on {}…", ctx.tag, git::short(&commit));
    ctx.run("git", &["tag", &ctx.tag, &commit])?;
    ctx.run("git", &["push", "origin", &ctx.tag])?;
    Ok(())
}

/// Dev branches: squash-merge the branch into main and tag that commit.
fn squash_merge_and_tag(ctx: &Ctx, branch: &str, pre_assets: usize) -> Result<()> {
    require_built_tree(ctx, branch)?;
    ctx.require_confirm(&format!(
        "Promote {} ({pre_assets} assets) to {}: squash-merge '{branch}' into {}, tag, publish?",
        ctx.pre_tag, ctx.tag, ctx.cfg.main_branch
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
    git::checkout_main_ff(ctx)?;
    ctx.run("git", &["merge", "--squash", branch])?;
    ctx.run("git", &["commit", "-m", &msg])?;
    ctx.run("git", &["push", "origin", main])?;

    println!("Tagging {} on {main}…", ctx.tag);
    ctx.run("git", &["tag", &ctx.tag])?;
    ctx.run("git", &["push", "origin", &ctx.tag])?;
    ctx.run("git", &["checkout", branch])?;
    Ok(())
}

/// What is merged must be what the pre-release was built from: the branch's
/// files equal the -pre tag's. A commit after the last pre-release (even one
/// that leaves the build alone) would otherwise ship unbuilt.
fn require_built_tree(ctx: &Ctx, branch: &str) -> Result<()> {
    ctx.run("git", &["fetch", "origin", "--quiet", &format!("refs/tags/{0}:refs/tags/{0}", ctx.pre_tag), "--force"])?;
    let tree = |rev: &str| sh::capture("git", &["rev-parse", &format!("{rev}^{{tree}}")]);
    let built = tree(&ctx.pre_tag).with_context(|| format!("no tag '{}' to promote", ctx.pre_tag))?;
    if tree(branch)? != built {
        let changed = sh::capture("git", &["diff", "--stat", &ctx.pre_tag, branch]).unwrap_or_default();
        bail!(
            "'{branch}' has changed since {} was built:\n{changed}\n  \
             Re-cut the release candidate (`release --rc` or `release`) so the release is what was built.",
            ctx.pre_tag
        );
    }
    Ok(())
}

fn retarget_and_verify(ctx: &Ctx, pre_assets: usize) -> Result<()> {
    let notes_file = ctx.notes_file()?;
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

    println!("Removing the now-orphaned {} tag…", ctx.pre_tag);
    ctx.run_lenient("git", &["push", "origin", "--delete", &ctx.pre_tag]);
    ctx.run_lenient("git", &["tag", "-d", &ctx.pre_tag]);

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
