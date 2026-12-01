//! GitHub operations via the `gh` CLI (which also handles auth).

use crate::ctx::Ctx;
use crate::sh;
use anyhow::{Result, bail};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub is_prerelease: bool,
    pub is_draft: bool,
    pub assets: Vec<serde_json::Value>,
    pub url: String,
}

impl Release {
    pub fn asset_names(&self) -> Vec<String> {
        self.assets.iter().filter_map(|a| Some(a.get("name")?.as_str()?.to_owned())).collect()
    }
}

pub fn require() -> Result<()> {
    sh::require_tool("gh", "Install with: brew install gh  (then: gh auth login)")
}

/// The release for `tag`, or `None` if there is none.
pub fn view(tag: &str) -> Option<Release> {
    let json = sh::try_capture(
        "gh",
        &["release", "view", tag, "--json", "isPrerelease,isDraft,assets,url"],
    )?;
    serde_json::from_str(&json).ok()
}

/// Create or update the pre-release for `ctx.pre_tag` with `assets`.
pub fn publish_pre(ctx: &Ctx, assets: &[&str]) -> Result<()> {
    let notes = ctx.notes_file()?;
    let notes_path = sh::path_str(notes.path())?;
    let title = format!("{} (pre-release)", ctx.cfg.title(&ctx.version));
    if view(&ctx.pre_tag).is_some() {
        println!("Pre-release {} exists — updating…", ctx.pre_tag);
        ctx.run(
            "gh",
            &["release", "edit", &ctx.pre_tag, "--title", &title, "--notes-file", notes_path, "--prerelease"],
        )?;
        if !assets.is_empty() {
            let mut args = vec!["release", "upload", &ctx.pre_tag];
            args.extend_from_slice(assets);
            args.push("--clobber");
            ctx.run("gh", &args)?;
            // The pre-release holds exactly this build: an asset an earlier
            // run uploaded under another name would be offered (and
            // installed) next to the new one.
            for stale in stale_assets(&view(&ctx.pre_tag).map(|r| r.asset_names()).unwrap_or_default(), assets) {
                println!("Removing {stale} (not part of this build)…");
                ctx.run("gh", &["release", "delete-asset", &ctx.pre_tag, &stale, "--yes"])?;
            }
        }
    } else {
        println!("Creating GitHub pre-release {}…", ctx.pre_tag);
        // --verify-tag: the tag was pushed already; never let gh invent one
        // on the default branch.
        let mut args = vec!["release", "create", &ctx.pre_tag];
        args.extend_from_slice(assets);
        args.extend_from_slice(&["--title", &title, "--notes-file", notes_path, "--prerelease", "--verify-tag"]);
        ctx.run("gh", &args)?;
    }
    Ok(())
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Run {
    database_id: u64,
    head_sha: String,
    created_at: String,
}

/// Find the workflow run for `sha` created at or after `since` (RFC 3339,
/// UTC — GitHub's createdAt format, so plain string comparison orders them).
/// Polls for up to a minute, since a run takes a few seconds to appear.
pub fn find_run(workflow: &str, event: &str, sha: &str, since: &str) -> Result<u64> {
    for _ in 0..30 {
        if let Some(json) = sh::try_capture(
            "gh",
            &[
                "run", "list", &format!("--workflow={workflow}"), &format!("--event={event}"),
                &format!("--commit={sha}"), "--json", "databaseId,headSha,createdAt",
            ],
        ) {
            let runs: Vec<Run> = serde_json::from_str(&json).unwrap_or_default();
            if let Some(r) = runs
                .iter()
                .filter(|r| r.head_sha == sha && r.created_at.as_str() >= since)
                .max_by(|a, b| a.created_at.cmp(&b.created_at))
            {
                return Ok(r.database_id);
            }
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    bail!(
        "no {workflow} run for commit {} appeared within 60s.\n  Check manually:  gh run list --workflow={workflow}",
        crate::git::short(sha)
    );
}

#[derive(Debug, Deserialize)]
struct Job {
    name: String,
    conclusion: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RunState {
    status: String,
    conclusion: Option<String>,
    jobs: Vec<Job>,
}

fn run_state(id: &str) -> Option<RunState> {
    let json = sh::try_capture("gh", &["run", "view", id, "--json", "status,conclusion,jobs"])?;
    serde_json::from_str(&json).ok()
}

/// What `watch` does after a run ended without success.
#[derive(Debug, PartialEq, Eq)]
pub enum AfterFailure {
    /// Re-run these failed jobs.
    Rerun(Vec<String>),
    GiveUp,
}

/// A cancelled run was stopped on purpose, so it is never re-run; otherwise
/// the failed jobs are, while re-runs are left. GitHub's `--failed` also
/// re-runs the jobs a failed one cancelled (fail-fast) and its dependents.
pub fn after_failure(run_conclusion: Option<&str>, jobs: &[(String, Option<String>)], reruns_left: u32) -> AfterFailure {
    if reruns_left == 0 || run_conclusion == Some("cancelled") {
        return AfterFailure::GiveUp;
    }
    let failed: Vec<String> = jobs
        .iter()
        .filter(|(_, c)| matches!(c.as_deref(), Some("failure" | "timed_out" | "startup_failure")))
        .map(|(n, _)| n.clone())
        .collect();
    if failed.is_empty() { AfterFailure::GiveUp } else { AfterFailure::Rerun(failed) }
}

/// Wait for the run; when it fails, re-run its failed jobs up to `reruns`
/// times (the jobs that passed keep their artifacts) before giving up.
pub fn watch(run_id: u64, what: &str, reruns: u32) -> Result<()> {
    let id = run_id.to_string();
    let mut left = reruns;
    loop {
        // 30 s, not gh's default 3 s: a CI run takes minutes, and a long
        // queue would otherwise spend a large share of the hourly API quota.
        if sh::run("gh", &["run", "watch", &id, "--exit-status", "--interval", "30"]).is_ok() {
            return Ok(());
        }
        let state = run_state(&id);
        let jobs: Vec<(String, Option<String>)> = state
            .as_ref()
            .map(|s| s.jobs.iter().map(|j| (j.name.clone(), j.conclusion.clone())).collect())
            .unwrap_or_default();
        let conclusion = state.as_ref().and_then(|s| s.conclusion.as_deref());
        match after_failure(conclusion, &jobs, left) {
            AfterFailure::Rerun(failed) => {
                left -= 1;
                println!(
                    "CI run {run_id} failed in: {}. Re-running the failed jobs ({left} more re-run{} after this)…",
                    failed.join(", "),
                    if left == 1 { "" } else { "s" }
                );
                sh::run("gh", &["run", "rerun", &id, "--failed"])?;
                // Until GitHub shows the new attempt, `gh run watch` would
                // report the finished one again.
                for _ in 0..30 {
                    if run_state(&id).is_some_and(|s| s.status != "completed") {
                        break;
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            AfterFailure::GiveUp => bail!(
                "CI run {run_id} for {what} failed.\n  View logs:   gh run view {run_id} --log-failed\n  \
                 Fix the problem, then re-run `release` to re-cut the pre-release."
            ),
        }
    }
}

pub fn download(run_id: u64, dir: &Path) -> Result<()> {
    sh::run("gh", &["run", "download", &run_id.to_string(), "-D", sh::path_str(dir)?])
}

/// The published asset names that none of `uploaded` (paths) carries.
pub fn stale_assets(published: &[String], uploaded: &[&str]) -> Vec<String> {
    let names: Vec<&str> =
        uploaded.iter().map(|p| std::path::Path::new(p).file_name().and_then(|f| f.to_str()).unwrap_or(p)).collect();
    published.iter().filter(|n| !names.contains(&n.as_str())).cloned().collect()
}

#[cfg(test)]
mod rerun_tests {
    use super::{AfterFailure, after_failure};

    fn jobs(list: &[(&str, &str)]) -> Vec<(String, Option<String>)> {
        list.iter().map(|(n, c)| (n.to_string(), Some(c.to_string()))).collect()
    }

    #[test]
    fn failed_jobs_are_rerun_while_reruns_are_left() {
        let j = jobs(&[("linux", "success"), ("windows", "failure"), ("mac", "timed_out")]);
        assert_eq!(
            after_failure(Some("failure"), &j, 2),
            AfterFailure::Rerun(vec!["windows".into(), "mac".into()])
        );
    }

    #[test]
    fn no_rerun_when_none_are_left() {
        let j = jobs(&[("windows", "failure")]);
        assert_eq!(after_failure(Some("failure"), &j, 0), AfterFailure::GiveUp);
    }

    #[test]
    fn a_cancelled_run_is_not_rerun() {
        let j = jobs(&[("windows", "cancelled"), ("linux", "failure")]);
        assert_eq!(after_failure(Some("cancelled"), &j, 2), AfterFailure::GiveUp);
    }

    #[test]
    fn nothing_to_rerun_without_a_failed_job() {
        let j = jobs(&[("linux", "success"), ("mac", "cancelled")]);
        assert_eq!(after_failure(Some("failure"), &j, 2), AfterFailure::GiveUp);
    }
}

#[cfg(test)]
mod stale_tests {
    use super::stale_assets;

    #[test]
    fn only_assets_this_build_did_not_upload() {
        let published = vec!["App-3.0.0.dmg".to_owned(), "App-mac-aarch64.dmg".to_owned(), "App-web.zip".to_owned()];
        let uploaded = ["/tmp/x/App-mac-aarch64.dmg", "/tmp/x/App-web.zip"];
        assert_eq!(stale_assets(&published, &uploaded), vec!["App-3.0.0.dmg".to_owned()]);
        assert!(stale_assets(&published[1..], &uploaded).is_empty());
    }
}
