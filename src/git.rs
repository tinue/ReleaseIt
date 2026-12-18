//! Git pre-conditions and helpers shared by all modes.

use crate::config::Branching;
use crate::ctx::Ctx;
use crate::sh;
use anyhow::{Result, bail};

pub fn current_branch() -> Result<String> {
    sh::capture("git", &["rev-parse", "--abbrev-ref", "HEAD"])
}

pub fn head() -> Result<String> {
    sh::capture("git", &["rev-parse", "HEAD"])
}

/// The commit `tag` points at on origin, or `None` if origin has no such tag.
pub fn remote_tag_commit(tag: &str) -> Result<Option<String>> {
    remote_tag_commit_in(std::path::Path::new("."), tag)
}

/// `remote_tag_commit` for the repository at `dir`.
pub fn remote_tag_commit_in(dir: &std::path::Path, tag: &str) -> Result<Option<String>> {
    let plain = format!("refs/tags/{tag}");
    let peeled = format!("{plain}^{{}}");
    let out = sh::capture("git", &["-C", sh::path_str(dir)?, "ls-remote", "origin", &plain, &peeled])?;
    let refs: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
    // An annotated tag lists its commit as the peeled ref.
    let pick = |name: &str| refs.iter().find(|(_, r)| *r == name).map(|(sha, _)| sha.to_string());
    Ok(pick(&peeled).or_else(|| pick(&plain)))
}

/// A commit SHA shortened for display.
pub fn short(sha: &str) -> &str {
    &sha[..7.min(sha.len())]
}

/// Check out main and fast-forward it to origin's.
pub fn checkout_main_ff(ctx: &Ctx) -> Result<()> {
    let main = ctx.cfg.main_branch.as_str();
    ctx.run("git", &["fetch", "origin", main, "--quiet"])?;
    ctx.run("git", &["checkout", main])?;
    ctx.run("git", &["merge", "--ff-only", &format!("origin/{main}")])
}

/// The branch rule of `branching`: a dev branch (not main), or under trunk
/// main or a maintenance branch.
pub fn require_release_branch(ctx: &Ctx, branch: &str, what: &str) -> Result<()> {
    match ctx.cfg.branching {
        Branching::Dev if branch == ctx.cfg.main_branch => {
            bail!("{what} must run from a development branch, not '{branch}'.")
        }
        Branching::Dev => Ok(()),
        Branching::Trunk if ctx.cfg.is_trunk_release_branch(branch) => Ok(()),
        Branching::Trunk => bail!(
            "{what} must run from '{}' or a maintenance branch ({}), not '{branch}'.",
            ctx.cfg.main_branch,
            if ctx.cfg.maintenance_branches.is_empty() { "none configured".to_string() } else { ctx.cfg.maintenance_branches.join(", ") }
        ),
    }
}

/// Unstaged changes are the one pre-condition we recover from instead of
/// aborting: offer to stash them, and pop the stash again when the guard is
/// dropped, however the run ends (success or error). Staged-but-uncommitted
/// changes and unpushed commits still hard-abort — those are work the user
/// must decide about explicitly, not something safe to shelve automatically.
pub struct StashGuard {
    stashed: bool,
}

impl StashGuard {
    pub fn acquire(ctx: &Ctx) -> Result<Self> {
        if sh::succeeds("git", &["diff", "--quiet"]) {
            return Ok(Self { stashed: false });
        }
        println!("Unstaged changes present:");
        sh::run("git", &["status", "--short"])?;
        if !ctx.confirm("Stash them and restore after the release finishes?")? {
            bail!("aborted: commit or stash unstaged changes first.");
        }
        ctx.run("git", &["stash", "push", "-m", "release autostash"])?;
        Ok(Self { stashed: !ctx.dry_run })
    }
}

impl Drop for StashGuard {
    fn drop(&mut self) {
        if self.stashed {
            println!("Restoring stashed changes…");
            if let Err(e) = sh::run("git", &["stash", "pop"]) {
                eprintln!("Warning: {e}. Your changes are still in `git stash list`.");
            }
        }
    }
}

/// Back to the branch a run started from when it ends early on another one, so
/// that it can be run again. Only for runs that begin with a clean index and
/// hold a `StashGuard`: what is dropped is the run's own unfinished work.
pub struct BranchGuard {
    branch: Option<String>,
}

impl BranchGuard {
    pub fn new(ctx: &Ctx, branch: &str) -> Self {
        Self { branch: (!ctx.dry_run).then(|| branch.to_string()) }
    }
}

impl Drop for BranchGuard {
    fn drop(&mut self) {
        let Some(branch) = &self.branch else { return };
        if current_branch().is_ok_and(|b| b == *branch) {
            return;
        }
        println!("Back to {branch}…");
        if let Err(e) = sh::run("git", &["checkout", "-q", "-f", branch]) {
            eprintln!("Warning: {e}. Check out '{branch}' yourself before you run this again.");
        }
    }
}

pub fn require_clean_index() -> Result<()> {
    if !sh::succeeds("git", &["diff", "--cached", "--quiet"]) {
        sh::run("git", &["status", "--short"])?;
        bail!("staged but uncommitted changes present. Commit them first.");
    }
    Ok(())
}

pub fn upstream(branch: &str) -> Result<String> {
    match sh::try_capture("git", &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"]) {
        // A dev branch created by renaming the previous one keeps tracking
        // the old remote branch; comparing against that would report every
        // commit since as "unpushed".
        Some(u) if !u.is_empty() && u != format!("origin/{branch}") => bail!(
            "branch '{branch}' tracks '{u}' instead of 'origin/{branch}'. Run: git push -u origin {branch}"
        ),
        Some(u) if !u.is_empty() => Ok(u),
        _ => bail!("branch '{branch}' has no upstream. Run: git push -u origin {branch}"),
    }
}

pub fn require_in_sync(branch: &str, upstream: &str) -> Result<()> {
    let local = head()?;
    let Some(remote) = sh::try_capture("git", &["rev-parse", upstream]) else {
        bail!("could not resolve upstream '{upstream}'.");
    };
    if local == remote {
        return Ok(());
    }
    let ahead = sh::capture("git", &["rev-list", "--count", &format!("{upstream}..HEAD")])?;
    if ahead != "0" {
        bail!("{ahead} unpushed commit(s) on '{branch}'. Push before releasing.");
    }
    let behind = sh::capture("git", &["rev-list", "--count", &format!("HEAD..{upstream}")])?;
    bail!("'{branch}' is {behind} commit(s) behind '{upstream}'. Pull before releasing.");
}

/// Fails if main has commits this branch lacks (e.g. a patch merged to main
/// but not back into the dev branch), which would make the squash-merge at
/// --release time conflict or silently revert it.
pub fn require_ff_into_main(ctx: &Ctx, branch: &str) -> Result<()> {
    let main = &ctx.cfg.main_branch;
    sh::run("git", &["fetch", "origin", main, "--quiet"])?;
    let main_sha = sh::capture("git", &["rev-parse", &format!("origin/{main}")])?;
    let base = sh::capture("git", &["merge-base", "HEAD", &format!("origin/{main}")])?;
    if base != main_sha {
        bail!(
            "'{branch}' cannot be fast-forward merged into {main}: {main} has commits not on this branch.\n  \
             Merge or rebase onto {main} first:  git merge origin/{main}"
        );
    }
    Ok(())
}

pub fn tag_exists(tag: &str) -> bool {
    sh::succeeds("git", &["rev-parse", "-q", "--verify", &format!("refs/tags/{tag}")])
}

pub fn branch_exists_local(name: &str) -> bool {
    sh::succeeds("git", &["show-ref", "--verify", "--quiet", &format!("refs/heads/{name}")])
}

pub fn branch_exists_remote(name: &str) -> bool {
    sh::succeeds("git", &["ls-remote", "--exit-code", "--heads", "origin", name])
}

/// How much `--local` asks of the checkouts (`--check`, `--strict`); a train
/// on GitHub always wants `Pushed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Strictness {
    /// Build the checkouts as they are.
    None,
    /// No uncommitted changes (staged, unstaged or untracked, not ignored).
    Clean,
    /// Clean, and the branch is what its upstream on the remote has (fetched).
    Pushed,
}

/// How the checkout of a repository stands.
#[derive(Debug, Clone, Default)]
pub struct Checkout {
    /// None: a detached HEAD.
    pub branch: Option<String>,
    /// Files changed and not committed, from the repository's top.
    pub dirty: Vec<String>,
    /// Commits the upstream branch does not have, and the other way round.
    pub ahead: u64,
    pub behind: u64,
    /// The upstream branch, "origin/dev-1.0.0"; None when there is none.
    pub upstream: Option<String>,
    /// The upstream branch could not be fetched.
    pub unreachable: bool,
}

impl Checkout {
    /// What keeps the repository from `level`, one line per problem.
    pub fn problems(&self, level: Strictness) -> Vec<String> {
        let mut problems = Vec::new();
        if level == Strictness::None {
            return problems;
        }
        if !self.dirty.is_empty() {
            let more = if self.dirty.len() > 5 { format!(" and {} more", self.dirty.len() - 5) } else { String::new() };
            problems.push(format!("uncommitted changes: {}{more}", self.dirty[..self.dirty.len().min(5)].join(", ")));
        }
        if level < Strictness::Pushed {
            return problems;
        }
        let Some(branch) = &self.branch else {
            problems.push("not on a branch (detached HEAD)".to_string());
            return problems;
        };
        let Some(up) = &self.upstream else {
            problems.push(format!("'{branch}' has no upstream: git push -u origin {branch}"));
            return problems;
        };
        if self.unreachable {
            problems.push(format!("cannot fetch '{up}'"));
        }
        if self.ahead > 0 {
            problems.push(format!("{} unpushed commit(s) on '{branch}'", self.ahead));
        }
        if self.behind > 0 {
            problems.push(format!("'{branch}' is {} commit(s) behind '{up}'", self.behind));
        }
        problems
    }
}

/// What keeps the repository at `dir` from `level`, one line per problem;
/// empty when nothing does. `Pushed` fetches the branch's upstream.
pub fn checkout_problems(dir: &std::path::Path, level: Strictness) -> Result<Vec<String>> {
    Ok(checkout(dir, level)?.problems(level))
}

/// The state of the repository at `dir`, as far as `level` asks for it.
pub fn checkout(dir: &std::path::Path, level: Strictness) -> Result<Checkout> {
    let d = sh::path_str(dir)?;
    let mut c = Checkout::default();
    if level == Strictness::None {
        return Ok(c);
    }
    // "XY path"; the captured output is trimmed, so the first line may have lost X's space.
    c.dirty = sh::capture("git", &["-C", d, "status", "--porcelain"])?
        .lines()
        .map(|l| l.trim_start().split_once(' ').map_or(l, |(_, p)| p.trim_start()).to_string())
        .collect();
    if level < Strictness::Pushed {
        return Ok(c);
    }
    // Also names the branch of a repository without commits.
    c.branch = sh::try_capture("git", &["-C", d, "symbolic-ref", "--short", "-q", "HEAD"]).filter(|b| !b.is_empty());
    if c.branch.is_none() {
        return Ok(c);
    }
    c.upstream = sh::try_capture("git", &["-C", d, "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .filter(|u| !u.is_empty());
    let Some(up) = &c.upstream else {
        return Ok(c);
    };
    let (remote, remote_branch) = up.split_once('/').unwrap_or(("origin", up));
    if !sh::succeeds("git", &["-C", d, "fetch", "-q", remote, remote_branch]) {
        c.unreachable = true;
        return Ok(c);
    }
    let counts = sh::capture("git", &["-C", d, "rev-list", "--left-right", "--count", "HEAD...@{u}"])?;
    let mut n = counts.split_whitespace().map(|x| x.parse::<u64>().unwrap_or(0));
    (c.ahead, c.behind) = (n.next().unwrap_or(0), n.next().unwrap_or(0));
    Ok(c)
}
