//! GitHub operations via the `gh` CLI (which also handles auth).

use crate::ctx::Ctx;
use crate::sh;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::io::Write;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    pub is_prerelease: bool,
    pub is_draft: bool,
    pub assets: Vec<Asset>,
    pub url: String,
    #[serde(default)]
    pub body: String,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    /// "sha256:…"; none for assets uploaded before GitHub recorded it.
    #[serde(default)]
    pub digest: Option<String>,
}

impl Release {
    pub fn asset_names(&self) -> Vec<String> {
        self.assets.iter().map(|a| a.name.clone()).collect()
    }

    /// Whether an asset has this SHA-256.
    pub fn has_digest(&self, sha256: &str) -> bool {
        let digests = self.assets.iter().filter_map(|a| a.digest.as_deref()?.strip_prefix("sha256:"));
        digests.into_iter().any(|d| d.eq_ignore_ascii_case(sha256))
    }

    /// The commit this release was built from, recorded when its pre-release
    /// was finished (`finish_pre`) and kept when that is promoted.
    pub fn built_commit(&self) -> Option<String> {
        let re = regex::Regex::new(r"<!-- releaseit: built ([0-9a-f]+) -->").unwrap();
        Some(re.captures(&self.body)?[1].to_string())
    }
}

pub fn require() -> Result<()> {
    sh::require_tool("gh", "Install with: brew install gh  (then: gh auth login)")
}

/// `gh` is there and logged in.
pub fn require_login() -> Result<()> {
    require()?;
    let (ok, _, err) = sh::output_in(Path::new("."), "gh", &["auth", "status"])?;
    if !ok {
        bail!("gh is not logged in (gh auth login): {}", err.trim());
    }
    Ok(())
}

/// The release for `tag` of the repository here, or `None` if there is none.
pub fn view(tag: &str) -> Result<Option<Release>> {
    view_in(Path::new("."), tag)
}

/// The release for `tag` of the repository at `dir`, or `None` if there is
/// none. Only GitHub's own "release not found" means none: no login or no
/// connection is an error, never "not released".
pub fn view_in(dir: &Path, tag: &str) -> Result<Option<Release>> {
    view_with(dir, tag, &[])
}

/// The release for `tag` of the GitHub repository `repo` (`owner/name`).
pub fn view_of(repo: &str, tag: &str) -> Result<Option<Release>> {
    view_with(Path::new("."), tag, &["-R", repo])
}

fn view_with(dir: &Path, tag: &str, more: &[&str]) -> Result<Option<Release>> {
    let args = [&["release", "view", tag, "--json", "isPrerelease,isDraft,assets,url,body"], more].concat();
    let (ok, out, err) = sh::output_in(dir, "gh", &args)?;
    if ok {
        return Ok(Some(serde_json::from_str(&out).context("gh release view: unexpected answer")?));
    }
    if err.contains("release not found") {
        return Ok(None);
    }
    bail!("cannot ask GitHub for the release {tag}: {}", err.trim());
}

/// The last step of a pre-release: record in its notes, invisibly, that it
/// was built from `commit`. Without it the pre-release counts as unfinished.
pub fn finish_pre(ctx: &Ctx, commit: &str) -> Result<()> {
    let notes = notes_built(ctx, Some(commit))?;
    ctx.run("gh", &["release", "edit", &ctx.pre_tag, "--notes-file", sh::path_str(notes.path())?])
}

/// The release notes, with the commit the release was built from if that is
/// known. A release keeps it: on dev branches its tag is on another commit,
/// and a pin `by: build` names this one.
pub fn notes_built(ctx: &Ctx, commit: Option<&str>) -> Result<tempfile::NamedTempFile> {
    let mut notes = ctx.notes_file()?;
    if let Some(commit) = commit {
        write!(notes, "\n<!-- releaseit: built {commit} -->\n")?;
    }
    Ok(notes)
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
    /// For a dispatched run the branch or tag it was dispatched at.
    #[serde(default)]
    head_branch: String,
    created_at: String,
}

/// The run ID in what `gh workflow run` printed: recent `gh` reports the run
/// it started as `https://github.com/<owner>/<repo>/actions/runs/<id>`.
/// `None` when it reported none (older `gh`, or an API answer without a body).
pub fn dispatched_run_id(output: &str) -> Option<u64> {
    let re = regex::Regex::new(r"/actions/runs/(\d+)").unwrap();
    re.captures(output)?.get(1)?.as_str().parse().ok()
}

/// How often, every 2 s, `find_run` looks: 5 minutes. GitHub's run list by
/// commit can lag the run itself by well over a minute.
const FIND_RUN_TRIES: u32 = 150;
/// The same for `existing_run`, every 5 s: a minute.
const EXISTING_RUN_TRIES: u32 = 12;

/// Wait `secs` before asking GitHub again. RELEASEIT_POLL_SECS overrides it
/// (the tests set 0).
fn pause(secs: u64) {
    let secs = std::env::var("RELEASEIT_POLL_SECS").ok().and_then(|s| s.parse().ok()).unwrap_or(secs);
    std::thread::sleep(Duration::from_secs(secs));
}

/// The newest run of `workflow` dispatched at `tag` for commit `sha`, if
/// GitHub has one: looked for again for a while, as it lists a run late.
pub fn existing_run(workflow: &str, tag: &str, sha: &str) -> Option<u64> {
    poll_run(workflow, sha, EXISTING_RUN_TRIES, 5, |r| r.head_branch == tag)
}

/// The newest dispatched run of `workflow` for commit `sha` that is `wanted`,
/// looked for `tries` times, every `secs` seconds.
fn poll_run(workflow: &str, sha: &str, tries: u32, secs: u64, wanted: impl Fn(&Run) -> bool) -> Option<u64> {
    for i in 0..tries {
        if i > 0 {
            pause(secs);
        }
        let newest = runs_of(workflow, sha).into_iter().filter(|r| wanted(r)).max_by(|a, b| a.created_at.cmp(&b.created_at));
        if let Some(r) = newest {
            return Some(r.database_id);
        }
    }
    None
}

/// The dispatched runs of `workflow` for commit `sha` GitHub lists now.
fn runs_of(workflow: &str, sha: &str) -> Vec<Run> {
    let json = sh::try_capture(
        "gh",
        &[
            "run", "list", &format!("--workflow={workflow}"), "--event=workflow_dispatch",
            &format!("--commit={sha}"), "--json", "databaseId,headSha,headBranch,createdAt",
        ],
    );
    let runs: Vec<Run> = json.and_then(|j| serde_json::from_str(&j).ok()).unwrap_or_default();
    runs.into_iter().filter(|r| r.head_sha == sha).collect()
}

/// Make the run `id` one that can still succeed: one that failed has its
/// failed jobs re-run. False when it cannot: cancelled, or too old for GitHub
/// to re-run.
pub fn revive(run_id: u64) -> bool {
    let id = run_id.to_string();
    let Some(state) = asking_again(run_id, || run_state(&id)) else {
        return false;
    };
    match (state.status.as_str(), state.conclusion.as_deref()) {
        ("completed", Some("success")) => true,
        ("completed", Some("cancelled")) => false,
        ("completed", _) => {
            println!("CI run {run_id} failed; re-running its failed jobs…");
            rerun_failed(&id).is_ok()
        }
        _ => true,
    }
}

/// Re-run the failed jobs of run `id`, and wait until GitHub shows the new
/// attempt: `gh run watch` would report the finished one again.
fn rerun_failed(id: &str) -> Result<()> {
    sh::run("gh", &["run", "rerun", id, "--failed"])?;
    for _ in 0..30 {
        if run_state(id).is_some_and(|s| s.status != "completed") {
            break;
        }
        pause(2);
    }
    Ok(())
}

/// Find the workflow run for `sha` created at or after `since` (RFC 3339,
/// UTC — GitHub's createdAt format, so plain string comparison orders them).
/// Polls up to `FIND_RUN_TRIES` times, since a run can take a while to be
/// listed. Used when the dispatch reported no run.
pub fn find_run(workflow: &str, sha: &str, since: &str) -> Result<u64> {
    if let Some(id) = poll_run(workflow, sha, FIND_RUN_TRIES, 2, |r| r.created_at.as_str() >= since) {
        return Ok(id);
    }
    bail!(
        "no {workflow} run for commit {} appeared within {} minutes.\n  Check manually:  gh run list --workflow={workflow}",
        crate::git::short(sha),
        FIND_RUN_TRIES * 2 / 60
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
        pause(secs);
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
                 To go on with it later, run `release` again.",
                LOOKUP_RETRY_SECS.len() + 1
            ),
        };
        let jobs: Vec<JobOutcome> = state.jobs.iter().map(JobOutcome::from).collect();
        let conclusion = state.conclusion.as_deref();
        let give_up = |why: String| {
            anyhow::anyhow!(
                "CI run {run_id} for {what} failed{why}.\n  View logs:   gh run view {run_id} --log-failed\n  \
                 Fix the problem, commit and push: `release` then cuts the pre-release again.\n  \
                 If it was a passing failure, just run `release` again: it re-runs the failed jobs and goes on."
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
                rerun_failed(&id)?;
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
