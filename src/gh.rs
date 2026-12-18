//! GitHub operations via the `gh` CLI (which also handles auth).

use crate::ctx::Ctx;
use crate::sh;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub is_prerelease: bool,
    pub is_draft: bool,
    pub assets: Vec<Asset>,
    pub url: String,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
}

impl Release {
    pub fn asset_names(&self) -> Vec<String> {
        self.assets.iter().map(|a| a.name.clone()).collect()
    }
}

pub fn require() -> Result<()> {
    sh::require_tool("gh", "Install with: brew install gh  (then: gh auth login)")
}

/// The release for `tag` of the repository here, or `None` if there is none.
pub fn view(tag: &str) -> Result<Option<Release>> {
    view_in(Path::new("."), tag)
}

/// The release for `tag` of the repository at `dir`, or `None` if there is
/// none. Only GitHub's own "release not found" means none: no login or no
/// connection is an error, never "not released".
pub fn view_in(dir: &Path, tag: &str) -> Result<Option<Release>> {
    let args = ["release", "view", tag, "--json", "isPrerelease,isDraft,assets,url"];
    let (ok, out, err) = sh::output_in(dir, "gh", &args)?;
    if ok {
        return Ok(Some(serde_json::from_str(&out).context("gh release view: unexpected answer")?));
    }
    if err.contains("release not found") {
        return Ok(None);
    }
    bail!("cannot ask GitHub for the release {tag}: {}", err.trim());
}

/// Create or update the pre-release for `ctx.pre_tag` with `assets`.
pub fn publish_pre(ctx: &Ctx, assets: &[&str]) -> Result<()> {
    let notes = ctx.notes_file()?;
    let notes_path = sh::path_str(notes.path())?;
    let title = format!("{} (pre-release)", ctx.cfg.title(&ctx.version));
    if let Some(existing) = view(&ctx.pre_tag)? {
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
            // installed) next to the new one. `--clobber` only replaces, so
            // those are the ones published before minus the ones uploaded.
            for stale in stale_assets(&existing.asset_names(), assets) {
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

/// The run ID in what `gh workflow run` printed: recent `gh` reports the run
/// it started as `https://github.com/<owner>/<repo>/actions/runs/<id>`.
/// `None` when it reported none (older `gh`, or an API answer without a body).
pub fn dispatched_run_id(output: &str) -> Option<u64> {
    let re = regex::Regex::new(r"/actions/runs/(\d+)").unwrap();
    re.captures(output)?.get(1)?.as_str().parse().ok()
}

/// How long `find_run` keeps looking. GitHub's run list by commit can lag
/// the run itself by well over a minute.
const FIND_RUN_TIMEOUT: Duration = Duration::from_secs(300);

/// Find the workflow run for `sha` created at or after `since` (RFC 3339,
/// UTC — GitHub's createdAt format, so plain string comparison orders them).
/// Polls for up to `FIND_RUN_TIMEOUT`, since a run can take a while to be
/// listed. Used when the run's ID isn't known (tag-push workflows, or a
/// dispatch that reported no run).
pub fn find_run(workflow: &str, event: &str, sha: &str, since: &str) -> Result<u64> {
    let start = std::time::Instant::now();
    while start.elapsed() < FIND_RUN_TIMEOUT {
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
        "no {workflow} run for commit {} appeared within {}s.\n  Check manually:  gh run list --workflow={workflow}",
        crate::git::short(sha),
        FIND_RUN_TIMEOUT.as_secs()
    );
}

#[derive(Debug, Deserialize)]
struct Step {
    name: String,
    conclusion: Option<String>,
}

#[derive(Debug, Deserialize)]
struct Job {
    name: String,
    conclusion: Option<String>,
    #[serde(default)]
    steps: Vec<Step>,
}

#[derive(Debug, Deserialize)]
struct RunState {
    status: String,
    conclusion: Option<String>,
    jobs: Vec<Job>,
}

/// What `release --attach` checks about the run it is given.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunInfo {
    pub head_sha: String,
    pub workflow_name: String,
    pub event: String,
    pub status: String,
    pub url: String,
}

/// The run with ID `run_id`, asked a few times: GitHub can answer 404 for a
/// run it just started.
pub fn run_info(run_id: u64) -> Result<RunInfo> {
    let id = run_id.to_string();
    let args = ["run", "view", &id, "--json", "headSha,workflowName,event,status,url"];
    let json = match asking_again(run_id, || sh::try_capture("gh", &args)) {
        Some(json) => json,
        // Once more, to show gh's own error.
        None => sh::capture("gh", &args)?,
    };
    Ok(serde_json::from_str(&json)?)
}

/// The run ID in `arg`: a number, or a run URL as GitHub and `gh` show it.
pub fn parse_run_id(arg: &str) -> Result<u64, String> {
    arg.trim()
        .parse()
        .ok()
        .or_else(|| dispatched_run_id(arg))
        .ok_or_else(|| format!("'{arg}' is neither a run number nor a …/actions/runs/<number> URL"))
}

fn run_state(id: &str) -> Option<RunState> {
    let json = sh::try_capture("gh", &["run", "view", id, "--json", "status,conclusion,jobs"])?;
    serde_json::from_str(&json).ok()
}

/// How a failed CI run is re-run: up to `count` times, never when a step
/// matching one of `never_in` (glob patterns, case ignored) failed.
#[derive(Debug, Clone, Copy)]
pub struct Reruns<'a> {
    pub count: u32,
    pub never_in: &'a [String],
}

/// A job of a finished run: its name, conclusion and the steps that failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobOutcome {
    pub name: String,
    pub conclusion: Option<String>,
    pub failed_steps: Vec<String>,
}

impl From<&Job> for JobOutcome {
    fn from(j: &Job) -> Self {
        JobOutcome {
            name: j.name.clone(),
            conclusion: j.conclusion.clone(),
            failed_steps: j
                .steps
                .iter()
                .filter(|s| s.conclusion.as_deref() == Some("failure"))
                .map(|s| s.name.clone())
                .collect(),
        }
    }
}

/// What `watch` does after a run ended without success.
#[derive(Debug, PartialEq, Eq)]
pub enum AfterFailure {
    /// Re-run these failed jobs.
    Rerun(Vec<String>),
    /// A step of the project's own failed ("job: step"): another attempt
    /// would fail the same way.
    Permanent(Vec<String>),
    GiveUp,
}

fn step_matches(step: &str, patterns: &[String]) -> bool {
    let opts = glob::MatchOptions {
        case_sensitive: false,
        ..Default::default()
    };
    patterns
        .iter()
        .any(|p| glob::Pattern::new(p).is_ok_and(|p| p.matches_with(step, opts)))
}

/// A cancelled run was stopped on purpose, so it is never re-run. A run
/// whose failed step matches `never_in` (the build, the tests) failed for a
/// reason of its own and is not re-run either; one that failed elsewhere (a
/// download, a runner that went away, a timeout) has its failed jobs re-run
/// while re-runs are left. GitHub's `--failed` also re-runs the jobs a
/// failed one cancelled (fail-fast) and its dependents.
pub fn after_failure(
    run_conclusion: Option<&str>,
    jobs: &[JobOutcome],
    never_in: &[String],
    reruns_left: u32,
) -> AfterFailure {
    if run_conclusion == Some("cancelled") {
        return AfterFailure::GiveUp;
    }
    let failed: Vec<&JobOutcome> = jobs
        .iter()
        .filter(|j| {
            matches!(
                j.conclusion.as_deref(),
                Some("failure" | "timed_out" | "startup_failure")
            )
        })
        .collect();
    let permanent: Vec<String> = failed
        .iter()
        .flat_map(|j| {
            j.failed_steps
                .iter()
                .filter(|s| step_matches(s, never_in))
                .map(move |s| format!("{}: {s}", j.name))
        })
        .collect();
    if !permanent.is_empty() {
        return AfterFailure::Permanent(permanent);
    }
    if reruns_left == 0 || failed.is_empty() {
        return AfterFailure::GiveUp;
    }
    AfterFailure::Rerun(failed.iter().map(|j| j.name.clone()).collect())
}

/// The pauses before asking GitHub again about a run it could not report on
/// (a 404 for a run just started, a dropped connection): about 2 minutes.
const LOOKUP_RETRY_SECS: [u64; 5] = [5, 10, 20, 30, 60];

/// `ask` about run `run_id` until it answers, pausing `LOOKUP_RETRY_SECS`
/// between tries; `None` when it never did.
fn asking_again<T>(run_id: u64, mut ask: impl FnMut() -> Option<T>) -> Option<T> {
    for secs in LOOKUP_RETRY_SECS {
        if let Some(answer) = ask() {
            return Some(answer);
        }
        println!("Could not get CI run {run_id} from GitHub; asking again in {secs} s…");
        std::thread::sleep(Duration::from_secs(secs));
    }
    ask()
}

/// How a watched run ended.
enum Ended {
    Success,
    Failed(RunState),
}

/// Wait for the run; when it fails for a passing reason, re-run its failed
/// jobs up to `reruns.count` times (the jobs that passed keep their
/// artifacts) before giving up. When GitHub can't tell about the run (it
/// answers 404 for a run it just reported starting), ask again a few times.
pub fn watch(run_id: u64, what: &str, reruns: Reruns) -> Result<()> {
    let id = run_id.to_string();
    let mut left = reruns.count;
    loop {
        let ended = asking_again(run_id, || {
            // 30 s, not gh's default 3 s: a CI run takes minutes, and a long
            // queue would otherwise spend a large share of the hourly API quota.
            if sh::run("gh", &["run", "watch", &id, "--exit-status", "--interval", "30"]).is_ok() {
                return Some(Ended::Success);
            }
            // `gh run watch` also fails when it can't read the run: only a
            // run GitHub shows as completed has failed.
            run_state(&id).filter(|s| s.status == "completed").map(Ended::Failed)
        });
        let state = match ended {
            Some(Ended::Success) => return Ok(()),
            Some(Ended::Failed(state)) => state,
            None => bail!(
                "GitHub did not report on CI run {run_id} for {what} after {} tries.\n  \
                 The run may well be going on:  gh run view {run_id}\n  \
                 Finish this pre-release with it later:  release --attach {run_id}",
                LOOKUP_RETRY_SECS.len() + 1
            ),
        };
        let jobs: Vec<JobOutcome> = state.jobs.iter().map(JobOutcome::from).collect();
        let conclusion = state.conclusion.as_deref();
        let give_up = |why: String| {
            anyhow::anyhow!(
                "CI run {run_id} for {what} failed{why}.\n  View logs:   gh run view {run_id} --log-failed\n  \
                 Fix the problem, then re-run `release` to re-cut the pre-release,\n  \
                 or re-run the run on GitHub and finish with:  release --attach {run_id}"
            )
        };
        match after_failure(conclusion, &jobs, reruns.never_in, left) {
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
            AfterFailure::Permanent(steps) => {
                return Err(give_up(format!(
                    " in {} (not re-run: it would fail again)",
                    steps.join(", ")
                )));
            }
            AfterFailure::GiveUp => return Err(give_up(String::new())),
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
    use super::{AfterFailure, JobOutcome, after_failure};

    fn job(name: &str, conclusion: &str, failed_steps: &[&str]) -> JobOutcome {
        JobOutcome {
            name: name.into(),
            conclusion: Some(conclusion.into()),
            failed_steps: failed_steps.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn never() -> Vec<String> {
        crate::config::default_no_rerun_steps()
    }

    #[test]
    fn failed_jobs_are_rerun_while_reruns_are_left() {
        let j = [
            job("linux", "success", &[]),
            job("windows", "failure", &["Install Qt6 (MSVC)"]),
            job("mac", "timed_out", &[]),
        ];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 2),
            AfterFailure::Rerun(vec!["windows".into(), "mac".into()])
        );
    }

    #[test]
    fn no_rerun_when_none_are_left() {
        let j = [job("windows", "failure", &["Fetch ROMs"])];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 0),
            AfterFailure::GiveUp
        );
    }

    #[test]
    fn a_cancelled_run_is_not_rerun() {
        let j = [
            job("windows", "cancelled", &[]),
            job("linux", "failure", &["Fetch ROMs"]),
        ];
        assert_eq!(
            after_failure(Some("cancelled"), &j, &never(), 2),
            AfterFailure::GiveUp
        );
    }

    #[test]
    fn nothing_to_rerun_without_a_failed_job() {
        let j = [job("linux", "success", &[]), job("mac", "cancelled", &[])];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 2),
            AfterFailure::GiveUp
        );
    }

    // Calc-U-59's run 46716418004: the web client's Playwright tests failed.
    #[test]
    fn a_failed_test_is_not_rerun() {
        let j = [
            job("desktop / linux-x86_64", "success", &[]),
            job("web", "failure", &["Test"]),
        ];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 2),
            AfterFailure::Permanent(vec!["web: Test".into()])
        );
    }

    #[test]
    fn a_failed_build_is_not_rerun_with_another_job_that_could_be() {
        let j = [
            job("windows", "failure", &["Install Qt6 (MSVC)"]),
            job("linux", "failure", &["Build AppImage"]),
            job("mac", "failure", &["Run tests"]),
        ];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 2),
            AfterFailure::Permanent(vec![
                "linux: Build AppImage".into(),
                "mac: Run tests".into()
            ])
        );
    }

    #[test]
    fn step_names_match_without_case_and_by_the_project_patterns() {
        let j = [
            job("web", "failure", &["Test the web client"]),
            job("help", "failure", &["BUILD"]),
        ];
        assert!(
            matches!(after_failure(Some("failure"), &j, &never(), 2), AfterFailure::Permanent(p) if p.len() == 2)
        );
        // A project that names no step as its own re-runs everything.
        assert_eq!(
            after_failure(Some("failure"), &j, &[], 2),
            AfterFailure::Rerun(vec!["web".into(), "help".into()])
        );
        let only_lint = vec!["lint".to_string()];
        assert_eq!(
            after_failure(Some("failure"), &j, &only_lint, 2),
            AfterFailure::Rerun(vec!["web".into(), "help".into()])
        );
    }

    #[test]
    fn a_job_lost_without_a_failed_step_is_rerun() {
        let j = [job("windows", "failure", &[])];
        assert_eq!(
            after_failure(Some("failure"), &j, &never(), 1),
            AfterFailure::Rerun(vec!["windows".into()])
        );
    }
}

#[cfg(test)]
mod stale_tests {
    use super::{dispatched_run_id, stale_assets};

    #[test]
    fn the_run_id_comes_from_the_dispatch_output() {
        let out = "\u{2713} Created workflow_dispatch event for build.yml at v1.2.0-pre\n\n\
                   https://github.com/me/app/actions/runs/46923864054\n\n\
                   To see the created workflow run, try: gh run view 46923864054\n";
        assert_eq!(dispatched_run_id(out), Some(46923864054));
        let old = "Created workflow_dispatch event for build.yml at v1.2.0-pre\n\n\
                   To see runs for this workflow, try: gh run list --workflow=build.yml\n";
        assert_eq!(dispatched_run_id(old), None);
    }

    #[test]
    fn an_attached_run_is_a_number_or_a_run_url() {
        use super::parse_run_id;
        assert_eq!(parse_run_id("46939646808"), Ok(46939646808));
        assert_eq!(parse_run_id("https://github.com/me/app/actions/runs/46939646808/job/1"), Ok(46939646808));
        assert!(parse_run_id("v0.1.0-pre").is_err());
    }

    #[test]
    fn only_assets_this_build_did_not_upload() {
        let published = vec!["App-3.0.0.dmg".to_owned(), "App-mac-aarch64.dmg".to_owned(), "App-web.zip".to_owned()];
        let uploaded = ["/tmp/x/App-mac-aarch64.dmg", "/tmp/x/App-web.zip"];
        assert_eq!(stale_assets(&published, &uploaded), vec!["App-3.0.0.dmg".to_owned()]);
        assert!(stale_assets(&published[1..], &uploaded).is_empty());
    }
}
