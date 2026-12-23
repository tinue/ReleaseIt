//! `release --next [--version X.Y.Z]`: from main, cut the next dev branch,
//! bump the version file, open a new "## [X.Y.Z] - <wip>" CHANGELOG section,
//! commit, push, and record the new branch in the project list
//! (`~/Development/1-ProjectList`). Pure git + file edits, no GitHub calls. With
//! `branching: trunk` no branch is cut: the bump is committed on main or the
//! maintenance branch it runs on.
//!
//! The tag `simplified` moves to the new version's start: the squash-merge
//! left the old one outside the new branch's history. Commits made on the old
//! branch after the release (`--next` was forgotten) are cherry-picked onto the
//! new one.

use crate::changelog;
use crate::config::Branching;
use crate::ctx::Ctx;
use crate::git::{self, StashGuard, Tags};
use crate::project_list;
use crate::sh;
use crate::simplified;
use crate::state::{Phase, bump_subject};
use crate::version::{self, VersionFile};
use anyhow::{Result, bail};

pub fn run(ctx: &Ctx, version_override: Option<&str>) -> Result<()> {
    if ctx.cfg.branching == Branching::Trunk {
        return run_trunk(ctx, version_override);
    }
    let tags = ctx.project().remote_tags()?;
    if version_override.is_none() && !released(ctx, &tags)? {
        return Ok(());
    }
    let main = ctx.cfg.main_branch.as_str();
    if !git::branch_exists_local(main) && !git::branch_exists_remote(main) {
        bail!("'{main}' does not exist yet locally or on origin. Run `release --release` first.");
    }
    // What to start is known, and checked, before the checkout changes.
    println!("Fetching {main}…");
    sh::run("git", &["fetch", "origin", main, "--quiet"])?;
    let vf = VersionFile::new(&ctx.cfg.version)?;
    let on_main = format!("origin/{main}:./{}", sh::path_str(&vf.path)?);
    let current = vf.read_text(&sh::capture("git", &["show", &on_main])?)?;
    let next = next_version(ctx, &current, version_override)?;
    let branch = ctx.cfg.next.branch.replace("{version}", &next);
    let on_origin = git::branch_exists_remote(&branch);
    // Only here, not on origin: a --next that stopped halfway. For a person to look at.
    if version_override.is_none() && on_origin {
        println!("{} {next} is started already, on branch '{branch}'; nothing to do:  git checkout {branch}", ctx.cfg.name);
        return Ok(());
    }
    if git::branch_exists_local(&branch) {
        bail!("branch '{branch}' already exists locally.");
    }
    if on_origin {
        bail!("branch '{branch}' already exists on origin.");
    }

    let left_behind = left_behind(ctx, &tags)?;
    let _stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;
    git::checkout_main_ff(ctx)?;

    println!("Starting {next} on branch {branch} (from {main} @ {current})…");
    ctx.run("git", &["checkout", "-b", &branch])?;

    commit_bump(ctx, &vf, &current, &next, &bump_subject(None, &next))?;
    // Before the late commits: those are still to be simplified.
    simplified::mark(ctx)?;
    let not_picked = left_behind.filter(|range| !bring_over(ctx, range));
    ctx.run("git", &["push", "-u", "origin", &branch])?;
    project_list::record_branch(ctx, &ctx.root, &branch);

    if ctx.dry_run {
        println!("Done.  [dry-run] No changes made.");
    } else {
        println!("Done.  {branch} is checked out and pushed, starting {next}.");
        println!(
            "  New CHANGELOG entries go under '## [{next}] - {}'; `release` publishes pre-releases and\n  \
             leaves it open, `release --rc` stamps the real date when you're ready.",
            ctx.cfg.changelog.wip_marker
        );
    }
    if let Some(range) = not_picked {
        println!(
            "Warning: commits made after the release could not be cherry-picked and are not on {branch}. \
             Bring them over:  git cherry-pick {range}"
        );
    }
    Ok(())
}

/// Cherry-pick `range` onto the new branch, all of it or nothing: whether it
/// worked. A conflict or a merge commit is for a person to resolve, and no
/// reason to leave the new branch half started.
fn bring_over(ctx: &Ctx, range: &str) -> bool {
    println!("Bringing over the commits made after the release ({range})…");
    // Empty commits are made on purpose, to build again: they do not stop it.
    let Err(e) = ctx.run("git", &["cherry-pick", "--keep-redundant-commits", range]) else {
        return true;
    };
    eprintln!("{e}; undoing the cherry-pick.");
    // Fails when git refused before it picked anything: nothing to undo then.
    sh::succeeds("git", &["cherry-pick", "--abort"]);
    false
}

/// The commits on this branch after the state that was released, which a new
/// branch cut from main does not have: "<commit>..<branch>".
fn left_behind(ctx: &Ctx, tags: &Tags) -> Result<Option<String>> {
    let branch = git::current_branch()?;
    if branch == ctx.cfg.main_branch || branch == "HEAD" || !tags.contains_key(&ctx.tag) {
        return Ok(None);
    }
    ctx.project().fetch_tag(&ctx.tag)?;
    let released = git::tree(&ctx.tag)?;
    let log = sh::capture("git", &["log", "--first-parent", "-n", "500", "--format=%H %T"])?;
    let base = log.lines().filter_map(|l| l.split_once(' ')).position(|(_, t)| t == released);
    Ok(base.filter(|n| *n > 0).and_then(|n| log.lines().nth(n)).map(|l| format!("{}..{branch}", git::short(l))))
}

/// Whether the current version is released, so that a next one can start;
/// says so when it is not. An interrupted `--release` is an error.
fn released(ctx: &Ctx, tags: &Tags) -> Result<bool> {
    let phase = ctx.project().phase(tags)?;
    super::refuse_promoting(ctx, phase)?;
    if phase == Phase::Released {
        return Ok(true);
    }
    println!("{} {} is not released yet; nothing to do: it is the next version.", ctx.cfg.name, ctx.version);
    Ok(false)
}

fn next_version(ctx: &Ctx, current: &str, version_override: Option<&str>) -> Result<String> {
    match version_override {
        Some(v) => Ok(v.to_string()),
        None => version::bump(current, ctx.cfg.next.bump),
    }
}

/// Bump the version file, run after_bump, open the CHANGELOG section, commit.
fn commit_bump(ctx: &Ctx, vf: &VersionFile, current: &str, next: &str, msg: &str) -> Result<()> {
    if ctx.dry_run {
        println!("[dry-run] would bump {} from {current} to {next}{}", vf.path.display(), vf.build_reset_note());
    } else {
        vf.write(&ctx.root, current, next)?;
    }
    for c in &ctx.cfg.next.after_bump {
        ctx.shell(c)?;
    }
    let text = ctx.changelog_text()?;
    let new = changelog::insert_next(&text, &ctx.cfg.changelog, &ctx.cfg.tag_prefix, current, next)?;
    ctx.write_file(&ctx.changelog_path(), &new, &format!("new '## [{next}]' section"))?;

    let mut add = vec!["add", sh::path_str(&vf.path)?, sh::path_str(&ctx.cfg.changelog.file)?];
    for f in &ctx.cfg.next.extra_files {
        add.push(sh::path_str(f)?);
    }
    ctx.run("git", &add)?;
    ctx.run("git", &["commit", "-m", msg])?;
    Ok(())
}

/// Trunk: bump on the current release branch (main or a maintenance branch).
fn run_trunk(ctx: &Ctx, version_override: Option<&str>) -> Result<()> {
    let branch = git::current_branch()?;
    git::require_release_branch(ctx, &branch, "--next")?;
    if version_override.is_none() && !released(ctx, &ctx.project().remote_tags()?)? {
        return Ok(());
    }
    let _stash = StashGuard::acquire(ctx)?;
    git::require_clean_index()?;
    git::require_in_sync(&branch, &git::upstream(&branch)?)?;

    let vf = VersionFile::new(&ctx.cfg.version)?;
    let current = vf.read(&ctx.root)?;
    if !git::tag_exists(&ctx.tag) {
        bail!("{current} is not released yet (no tag '{}'). Run `release --release` first.", ctx.tag);
    }
    let next = next_version(ctx, &current, version_override)?;
    println!("Starting {next} on {branch} (after {current})…");
    // Nothing is squashed here: a tag that is behind stays, for the commits
    // after it, maybe another product's, are still to be simplified.
    let simplified = simplified::problem(&ctx.root)?.is_none();
    // Several products share this branch: the message names the product.
    commit_bump(ctx, &vf, &current, &next, &bump_subject(Some(&ctx.cfg.name), &next))?;
    ctx.run("git", &["push"])?;
    if simplified {
        simplified::mark(ctx)?;
    }
    if ctx.dry_run {
        println!("Done.  [dry-run] No changes made.");
    } else {
        println!("Done.  {branch} starts {next}; new CHANGELOG entries go under '## [{next}] - {}'.", ctx.cfg.changelog.wip_marker);
    }
    Ok(())
}
