//! End-to-end lifecycle against a throwaway repo: a bare "origin", a clone
//! on a dev branch, and a fake `gh` on PATH that keeps release state in files
//! and logs every call.

mod common;

use common::{FAKE_GH, FakeGh, git, simplified};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Env {
    _tmp: tempfile::TempDir,
    work: PathBuf,
    remote: PathBuf,
    gh: FakeGh,
}

const DEFAULT_YAML: &str = r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
next: { bump: patch }
release:
  notes_suffix: "**Note**: suffix"
  commit_trailer: "[skip ci]"
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/demo.bin"]
    assets: ["dist/*.bin"]
"#;

fn setup() -> Env {
    setup_with(DEFAULT_YAML)
}

/// A bare "origin" and a clone of it on an empty main, under `dir`, with
/// the fake `gh`.
fn init_repo(dir: &Path) -> (PathBuf, PathBuf, FakeGh) {
    let remote = dir.join("origin.git");
    let work = dir.join("work");
    let gh = FakeGh::install(dir, FAKE_GH);
    git(dir, &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git(dir, &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["config", "user.email", "t@example.com"]);
    git(&work, &["config", "user.name", "Test"]);
    git(&work, &["checkout", "-q", "-b", "main"]);
    (remote, work, gh)
}

fn setup_with(yaml: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, work, gh) = init_repo(tmp.path());
    fs::write(work.join("README.md"), "x\n").unwrap();
    fs::write(work.join(".gitignore"), "dist/\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);

    git(&work, &["checkout", "-q", "-b", "dev-0.1.0"]);
    fs::write(work.join("Cargo.toml"), "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(work.join("CHANGELOG.md"), "# Changelog\n\n## [0.1.0] - WIP\n\n- **Feature** first\n").unwrap();
    fs::write(work.join("release.yaml"), yaml).unwrap();
    fs::create_dir_all(work.join("examples")).unwrap();
    fs::write(work.join("examples/a.txt"), "a\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "dev"]);
    git(&work, &["push", "-q", "-u", "origin", "dev-0.1.0"]);
    simplified(&work);

    Env { _tmp: tmp, work, remote, gh }
}

fn release(env: &Env, args: &[&str]) -> Output {
    env.gh.run(Command::new(env!("CARGO_BIN_EXE_release")).current_dir(&env.work).args(args))
}

fn ok(env: &Env, args: &[&str]) -> String {
    let out = release(env, args);
    assert!(out.status.success(), "release {args:?} failed");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Run `release`, which must fail; return its stderr.
fn fails(env: &Env, args: &[&str]) -> String {
    let out = release(env, args);
    assert!(!out.status.success(), "release {args:?} succeeded");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn gh_log(env: &Env) -> String {
    env.gh.log()
}

#[test]
fn full_cycle() {
    let env = setup();

    // Dry-run changes nothing.
    ok(&env, &["--dry-run"]);
    assert_eq!(git(&env.remote, &["tag"]), "");
    assert!(!gh_log(&env).contains("release create"));

    // Pre-release: -pre tag pushed, release created with the built asset.
    ok(&env, &["--yes"]);
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");
    let log = gh_log(&env);
    assert!(log.contains("release create v0.1.0-pre"), "{log}");
    assert!(log.contains("dist/demo.bin"));
    assert!(log.contains("--verify-tag"));
    assert!(env.gh.state.join("v0.1.0-pre.json").exists());
    // CHANGELOG untouched by a plain pre-release.
    assert!(fs::read_to_string(env.work.join("CHANGELOG.md")).unwrap().contains("## [0.1.0] - WIP"));

    // Built as it is already: nothing to do, also after the notes say so.
    let log = gh_log(&env).lines().count();
    assert!(ok(&env, &["--yes"]).contains("Demo 0.1.0 is pre-released as it is"));
    assert!(gh_log(&env).lines().skip(log).all(|l| l.starts_with("release view")));

    // Re-cut on a new commit, an empty one will do: updates instead of creating.
    git(&env.work, &["commit", "-q", "--allow-empty", "-m", "again"]);
    git(&env.work, &["push", "-q"]);
    ok(&env, &["--yes"]);
    assert!(gh_log(&env).contains("release edit v0.1.0-pre --title"));
    assert!(gh_log(&env).contains("release upload v0.1.0-pre"));
    simplified(&env.work);

    // --release refuses while the entry is open.
    fails(&env, &["--yes", "--release"]);

    // --rc dates the entry, commits and pushes it.
    ok(&env, &["--yes", "--rc"]);
    let cl = fs::read_to_string(env.work.join("CHANGELOG.md")).unwrap();
    assert!(!cl.contains("WIP") && cl.contains("## [0.1.0] - 20"), "{cl}");
    assert_eq!(git(&env.work, &["rev-parse", "HEAD"]), git(&env.remote, &["rev-parse", "dev-0.1.0"]));

    // --reopen undoes the date (commit + push), leaving the pre-release alone;
    // --release refuses again until the next --rc.
    ok(&env, &["--yes", "--reopen"]);
    assert!(fs::read_to_string(env.work.join("CHANGELOG.md")).unwrap().contains("## [0.1.0] - WIP\n"));
    assert_eq!(git(&env.remote, &["log", "-1", "--format=%s", "dev-0.1.0"]), "Reopen 0.1.0 CHANGELOG entry");
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");
    assert!(ok(&env, &["--yes", "--reopen"]).contains("already open"));
    fails(&env, &["--yes", "--release"]);
    ok(&env, &["--yes", "--rc"]);

    // Unstaged changes get stashed and restored.
    fs::write(env.work.join("README.md"), "dirty\n").unwrap();

    // --release: squash commit on main, real tag, retargeted release, -pre tag gone.
    ok(&env, &["--yes", "--release"]);
    assert_eq!(fs::read_to_string(env.work.join("README.md")).unwrap(), "dirty\n");
    git(&env.work, &["checkout", "-q", "README.md"]);
    assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.0");
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0");
    let msg = git(&env.remote, &["log", "-1", "--format=%B", "main"]);
    assert!(msg.starts_with("Release v0.1.0\n\n- **Feature** first"), "{msg}");
    assert!(msg.trim_end().ends_with("[skip ci]"));
    assert!(!msg.contains("suffix"), "notes_suffix must not go into the commit");
    assert!(gh_log(&env).contains("release edit v0.1.0-pre --tag v0.1.0"));
    assert!(env.gh.state.join("v0.1.0.json").exists());

    // --next: dev-0.1.1 from main with bumped version and a new section,
    // recorded in the project list next to the checkout.
    let list_dir = env.work.parent().unwrap().join("1-ProjectList");
    fs::create_dir_all(&list_dir).unwrap();
    git(&list_dir, &["init", "-q", "-b", "main"]);
    git(&list_dir, &["config", "user.email", "t@example.com"]);
    git(&list_dir, &["config", "user.name", "Test"]);
    let list = "default_branch: main\nrepositories:\n  misc:\n    - demo:      # the checkout\n      - dir=work\n      - branch=dev-0.1.0\n";
    fs::write(list_dir.join("repositories.yaml"), list).unwrap();
    git(&list_dir, &["add", "."]);
    git(&list_dir, &["commit", "-q", "-m", "init"]);
    let list_remote = env.work.parent().unwrap().join("list.git");
    git(&list_dir, &["init", "-q", "--bare", "-b", "main", list_remote.to_str().unwrap()]);
    git(&list_dir, &["remote", "add", "origin", list_remote.to_str().unwrap()]);
    git(&list_dir, &["push", "-q", "-u", "origin", "main"]);
    ok(&env, &["--yes", "--next"]);
    assert_eq!(
        fs::read_to_string(list_dir.join("repositories.yaml")).unwrap(),
        list.replace("dev-0.1.0", "dev-0.1.1")
    );
    assert_eq!(git(&list_remote, &["log", "-1", "--format=%s", "main"]), "demo: dev-0.1.1");
    assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.1");
    assert!(fs::read_to_string(env.work.join("Cargo.toml")).unwrap().contains("version = \"0.1.1\""));
    let cl = fs::read_to_string(env.work.join("CHANGELOG.md")).unwrap();
    assert!(cl.starts_with("# Changelog\n\n## [0.1.1] - WIP\n\n## [0.1.0] - 20"), "{cl}");
    assert_eq!(git(&env.remote, &["log", "-1", "--format=%s", "dev-0.1.1"]), "Bump version to 0.1.1");

    // The released version can't be reopened.
    git(&env.work, &["checkout", "-q", "dev-0.1.0"]);
    fails(&env, &["--yes", "--reopen"]);
    git(&env.work, &["checkout", "-q", "dev-0.1.1"]);

    // A second --next for the same version is refused.
    fails(&env, &["--yes", "--next", "--version", "0.1.1"]);
}

/// What does not apply to the version's state is skipped: exit 0, nothing changed.
#[test]
fn a_released_or_empty_version_is_skipped() {
    let env = setup();
    let state = |env: &Env| (git(&env.remote, &["for-each-ref"]), git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]));

    // Open: there is no next version to start.
    let before = state(&env);
    assert!(ok(&env, &["--yes", "--next"]).contains("0.1.0 is not released yet; nothing to do"));
    assert_eq!(state(&env), before);

    ok(&env, &["--yes", "--rc"]);
    ok(&env, &["--yes", "--release"]);
    let before = state(&env);
    for args in [&["--yes"][..], &["--yes", "--rc"], &["--yes", "--release"]] {
        let out = ok(&env, args);
        assert!(out.contains("Demo 0.1.0 is released; nothing to do.") && !out.contains("Warning"), "{out}");
    }
    assert_eq!(state(&env), before);

    // Work after the release, `--next` forgotten.
    fs::write(env.work.join("late.txt"), "x").unwrap();
    git(&env.work, &["add", "late.txt"]);
    git(&env.work, &["commit", "-q", "-m", "late"]);
    assert!(ok(&env, &["--yes"]).contains("Warning: 1 file(s) changed since v0.1.0"));
    git(&env.work, &["reset", "-q", "--hard", "HEAD~1"]);

    // Empty: --next ran, nothing is in the version yet.
    ok(&env, &["--yes", "--next"]);
    let before = state(&env);
    assert_eq!(before.1, "dev-0.1.1");
    for args in [&["--yes"][..], &["--yes", "--rc"], &["--yes", "--release"]] {
        let out = ok(&env, args);
        assert!(out.contains("Demo 0.1.1 has nothing to release") && !out.contains("Warning"), "{out}");
    }
    assert!(ok(&env, &["--yes", "--next"]).contains("0.1.1 is not released yet"));
    // From the released branch: the next version is started already.
    git(&env.work, &["checkout", "-q", "dev-0.1.0"]);
    assert!(ok(&env, &["--yes", "--next"]).contains("0.1.1 is started already, on branch 'dev-0.1.1'"));
    assert!(fails(&env, &["--yes", "--next", "--version", "0.1.1"]).contains("already exists"));
    assert_eq!(state(&env), (before.0, "dev-0.1.0".to_string()));

    // A commit without a CHANGELOG line is counted.
    git(&env.work, &["checkout", "-q", "dev-0.1.1"]);
    git(&env.work, &["commit", "-q", "--allow-empty", "-m", "nothing"]);
    fs::write(env.work.join("TODO.md"), "x").unwrap();
    git(&env.work, &["add", "TODO.md"]);
    git(&env.work, &["commit", "-q", "-m", "a todo"]);
    let out = ok(&env, &["--yes"]);
    assert!(out.contains("Warning: 1 commit(s) since v0.1.0"), "{out}");
}

/// GitHub not answering is an error, never "not released"; a final tag
/// without its GitHub release is an interrupted `--release`.
#[test]
fn an_unknown_or_unfinished_release_is_not_a_state_to_go_on_from() {
    let env = setup();
    git(&env.work, &["tag", "v0.1.0"]);
    git(&env.work, &["push", "-q", "origin", "v0.1.0"]);
    for args in [&["--yes"][..], &["--yes", "--rc"], &["--yes", "--next"]] {
        assert!(fails(&env, args).contains("its release is not finished: run `release --release` again"));
    }
    fs::write(env.gh.state.join("no-login"), "").unwrap();
    assert!(fails(&env, &["--yes"]).contains("cannot ask GitHub for the release v0.1.0: HTTP 401"));
}

#[test]
fn refuses_main_and_unpushed() {
    let env = setup();
    fs::write(env.work.join("x"), "1").unwrap();
    git(&env.work, &["add", "x"]);
    git(&env.work, &["commit", "-q", "-m", "unpushed"]);
    assert!(fails(&env, &["--yes"]).contains("unpushed"));

    // Renamed dev branch still tracking the previous version's remote branch.
    git(&env.work, &["branch", "-m", "dev-0.2.0"]);
    assert!(fails(&env, &["--yes"]).contains("tracks 'origin/dev-0.1.0' instead of 'origin/dev-0.2.0'"));

    git(&env.work, &["checkout", "-q", "main"]);
    // main predates the release setup; give it the files untracked.
    fs::write(env.work.join("Cargo.toml"), "[package]\nversion = \"0.1.0\"\n").unwrap();
    fs::write(env.work.join("release.yaml"), "name: Demo\nversion: { preset: cargo }\n").unwrap();
    assert!(fails(&env, &["--yes", "-C", env.work.to_str().unwrap()]).contains("development branch"));
}

#[test]
fn refuses_when_main_has_unmerged_commits() {
    let env = setup();
    git(&env.work, &["checkout", "-q", "main"]);
    fs::write(env.work.join("hotfix"), "1").unwrap();
    git(&env.work, &["add", "hotfix"]);
    git(&env.work, &["commit", "-q", "-m", "hotfix"]);
    git(&env.work, &["push", "-q", "origin", "main"]);
    git(&env.work, &["checkout", "-q", "dev-0.1.0"]);
    assert!(fails(&env, &["--yes"]).contains("fast-forward"));
}

#[test]
fn ci_dispatch_plus_local_step_publish_together() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
release:
  extra_assets: [{ zip: examples/, as: Demo-examples.zip }]
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/demo.bin"]
    assets: ["dist/*.bin"]
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: app-linux, file: "App-*.AppImage", as: Demo-linux.AppImage, executable: true }
"#,
    );
    ok(&env, &["--yes"]);
    let log = gh_log(&env);
    // CI is dispatched before the local step runs, then everything goes up in one create.
    let dispatch = log.find("workflow run build.yml --ref v0.1.0-pre").expect("dispatched");
    let create = log.find("release create v0.1.0-pre").expect("created");
    assert!(dispatch < create);
    let create_line = log.lines().find(|l| l.starts_with("release create")).unwrap();
    for name in ["demo.bin", "Demo-linux.AppImage", "Demo-examples.zip"] {
        assert!(create_line.contains(name), "{name} missing: {create_line}");
    }
    assert!(log.contains("run watch 43"), "waited on the run the dispatch reported");
    assert!(!log.contains("run list"), "no search by commit when the dispatch gave the run");
    assert!(env.gh.state.join("v0.1.0-pre.json").exists());
    let json = fs::read_to_string(env.gh.state.join("v0.1.0-pre.json")).unwrap();
    assert_eq!(json.matches("\"name\"").count(), 3, "{json}");
}

#[test]
fn dispatch_without_a_run_url_finds_the_run_by_commit() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
build:
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: app-linux, file: "App-*.AppImage", as: Demo-linux.AppImage, executable: true }
"#,
    );
    fs::write(env.gh.state.join("no-run-url"), "").unwrap();
    ok(&env, &["--yes"]);
    let log = gh_log(&env);
    assert!(log.contains("run list --workflow=build.yml"), "{log}");
    assert!(log.contains("run watch 42"), "picked the run for HEAD, not the old one");
    assert!(env.gh.state.join("v0.1.0-pre.json").exists());
}

const DISPATCH_YAML: &str = r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/demo.bin"]
    assets: ["dist/*.bin"]
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: app-linux, file: "App-*.AppImage", as: Demo-linux.AppImage, executable: true }
"#;

// Calc-U-1403's run 46939646808: GitHub answered 404 for the jobs of the run
// it had just reported starting.
#[test]
fn a_run_github_does_not_know_yet_is_asked_for_again() {
    let env = setup_with(DISPATCH_YAML);
    fs::write(env.gh.state.join("watch-404"), "").unwrap();
    fs::write(env.gh.state.join("view-404"), "").unwrap();
    let out = ok(&env, &["--yes"]);
    assert!(out.contains("asking again"), "{out}");
    let log = gh_log(&env);
    assert_eq!(log.matches("run watch 43").count(), 2, "{log}");
    assert!(!log.contains("run rerun"), "a run that didn't fail is not re-run: {log}");
    assert!(env.gh.state.join("v0.1.0-pre.json").exists());
}

fn push_pre_tag(env: &Env) {
    git(&env.work, &["tag", "-f", "v0.1.0-pre"]);
    git(&env.work, &["push", "-q", "-f", "origin", "v0.1.0-pre"]);
}

#[test]
fn attach_finishes_the_pre_release_with_the_given_run() {
    let env = setup_with(DISPATCH_YAML);
    push_pre_tag(&env);
    ok(&env, &["--attach", "https://github.com/me/demo/actions/runs/43", "--yes"]);
    let log = gh_log(&env);
    assert!(!log.contains("workflow run"), "nothing dispatched: {log}");
    assert!(log.contains("run watch 43"), "{log}");
    let create_line = log.lines().find(|l| l.starts_with("release create")).expect("created");
    for name in ["demo.bin", "Demo-linux.AppImage"] {
        assert!(create_line.contains(name), "{name} missing: {create_line}");
    }
}

/// A pre-release whose CI run did not end well counts as unfinished: `release`
/// again goes on with that run instead of building anew, or skipping it.
#[test]
fn an_unfinished_ci_build_is_continued() {
    let env = setup_with(DISPATCH_YAML);
    fs::write(env.gh.state.join("run-ended"), "failure").unwrap();
    assert!(fails(&env, &["--yes"]).contains("CI run 43 for v0.1.0-pre failed"));
    let sha = git(&env.work, &["rev-parse", "HEAD"]);
    let run = |id: u32, branch: &str| {
        format!("{{\"databaseId\":{id},\"headSha\":\"{sha}\",\"headBranch\":\"{branch}\",\"createdAt\":\"2026-01-0{}T00:00:00Z\"}}", id % 10)
    };
    // Run 49 is newer, but was dispatched at a branch.
    fs::write(env.gh.state.join("runs.json"), format!("[{},{}]", run(43, "v0.1.0-pre"), run(49, "dev-0.1.0"))).unwrap();

    let seen = gh_log(&env).len();
    ok(&env, &["--yes"]);
    let log = gh_log(&env)[seen..].to_string();
    assert!(log.contains("run rerun 43 --failed") && !log.contains("workflow run"), "{log}");
    assert!(log.contains("release create v0.1.0-pre"), "{log}");
    assert!(ok(&env, &["--yes"]).contains("pre-released as it is"));

    // Published, but stopped before it was marked finished: collected again.
    let body = env.gh.state.join("v0.1.0-pre.body");
    fs::write(&body, "notes\n").unwrap();
    let seen = gh_log(&env).len();
    ok(&env, &["--yes"]);
    let log = gh_log(&env)[seen..].to_string();
    assert!(!log.contains("rerun") && !log.contains("workflow run") && log.contains("run download 43"), "{log}");
    assert!(fs::read_to_string(&body).unwrap().contains(&format!("<!-- releaseit: built {sha} -->")));

    // A cancelled run, or none at all: dispatched again.
    for runs in [format!("[{}]", run(43, "v0.1.0-pre")), "[]".to_string()] {
        fs::write(&body, "notes\n").unwrap();
        fs::write(env.gh.state.join("runs.json"), &runs).unwrap();
        if runs != "[]" {
            fs::write(env.gh.state.join("run-ended"), "cancelled").unwrap();
        }
        let seen = gh_log(&env).len();
        let out = release(&env, &["--yes"]);
        let log = gh_log(&env)[seen..].to_string();
        assert!(log.contains("workflow run build.yml --ref v0.1.0-pre"), "{log}");
        assert_eq!(out.status.success(), runs == "[]");
        let _ = fs::remove_file(env.gh.state.join("run-ended"));
    }
}

/// What is built here only is built again.
#[test]
fn an_unfinished_local_build_is_cut_again() {
    let env = setup();
    fs::write(env.gh.state.join("fail-v0.1.0-pre"), "").unwrap();
    fails(&env, &["--yes"]);
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");
    fs::remove_file(env.gh.state.join("fail-v0.1.0-pre")).unwrap();
    assert!(ok(&env, &["--yes"]).contains("Done.  Pre-release v0.1.0-pre"));
}

/// `--release` stopped at each point is finished by running it again.
#[test]
fn an_interrupted_release_is_finished_by_running_it_again() {
    let candidate = || {
        let env = setup();
        ok(&env, &["--yes", "--rc"]);
        env
    };
    let released = |env: &Env| {
        assert_eq!(git(&env.remote, &["tag"]), "v0.1.0");
        assert_eq!(git(&env.remote, &["log", "--format=%s", "main"]), "Release v0.1.0\ninit");
        assert_eq!(git(&env.remote, &["rev-parse", "v0.1.0^{commit}"]), git(&env.remote, &["rev-parse", "main"]));
        assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.0");
        assert!(env.gh.state.join("v0.1.0.json").exists());
        // The release still says what it was built from.
        let built = format!("<!-- releaseit: built {} -->", git(&env.work, &["rev-parse", "dev-0.1.0"]));
        assert!(fs::read_to_string(env.gh.state.join("v0.1.0.body")).unwrap().contains(&built));
    };
    // origin refuses pushes to refs matching `what`.
    let refuse = |env: &Env, what: &str| {
        let hook = env.remote.join("hooks/update");
        fs::write(&hook, format!("#!/bin/sh\ncase \"$1\" in {what}) exit 1 ;; esac\n")).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    };

    // The push to main, then the push of the tag: back on the dev branch,
    // with the stashed changes.
    for what in ["refs/heads/main", "refs/tags/v0.1.0"] {
        let env = candidate();
        refuse(&env, what);
        fs::write(env.work.join("README.md"), "dirty\n").unwrap();
        fails(&env, &["--yes", "--release"]);
        assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.0");
        assert_eq!(fs::read_to_string(env.work.join("README.md")).unwrap(), "dirty\n");
        fs::remove_file(env.remote.join("hooks/update")).unwrap();
        ok(&env, &["--yes", "--release"]);
        released(&env);
    }

    // The GitHub release.
    let env = candidate();
    fs::write(env.gh.state.join("fail-edit"), "").unwrap();
    fails(&env, &["--yes", "--release"]);
    fs::remove_file(env.gh.state.join("fail-edit")).unwrap();
    assert!(fails(&env, &["--yes"]).contains("its release is not finished"));
    ok(&env, &["--yes", "--release"]);
    released(&env);

    // Only the -pre tag is left.
    git(&env.work, &["push", "-q", "origin", "dev-0.1.0:refs/tags/v0.1.0-pre"]);
    assert!(ok(&env, &["--yes", "--release"]).contains("finishing what an interrupted"));
    released(&env);
    assert!(ok(&env, &["--yes", "--release"]).contains("nothing to do"));
}

#[test]
fn attach_refuses_a_run_of_another_commit_or_checkout() {
    let env = setup_with(DISPATCH_YAML);
    assert!(fails(&env, &["--attach", "43", "--yes"]).contains("origin has no tag v0.1.0-pre"));

    push_pre_tag(&env);
    fs::write(env.gh.state.join("run-sha"), "0123456789abcdef").unwrap();
    assert!(fails(&env, &["--attach", "43", "--yes"]).contains("built commit 0123456"));
    fs::remove_file(env.gh.state.join("run-sha")).unwrap();

    // The local step would build a commit the tag doesn't point at.
    git(&env.work, &["commit", "-q", "--allow-empty", "-m", "later"]);
    assert!(fails(&env, &["--attach", "43", "--yes"]).contains("Check out that commit first"));
    assert!(!gh_log(&env).contains("release create"));
}

#[test]
fn missing_artifact_publishes_nothing() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
build:
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: app-windows, file: "*.exe", as: Demo.exe }
"#,
    );
    assert!(fails(&env, &["--yes"]).contains("app-windows"));
    assert!(!gh_log(&env).contains("release create"));
}

#[test]
fn undispatchable_workflow_pushes_nothing() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
build:
  - kind: github-dispatch
    workflow: build.yml
    artifacts: []
"#,
    );
    fs::write(env.gh.state.join("no-workflow"), "").unwrap();
    assert!(fails(&env, &["--yes"]).contains("isn't on the default branch"));
    assert!(git(&env.remote, &["tag", "-l"]).is_empty(), "no -pre tag pushed");
}

#[test]
fn notes_only_release_without_build_steps() {
    let env = setup_with("name: Demo\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\n");
    ok(&env, &["--yes", "--rc"]);
    assert!(gh_log(&env).contains("release create v0.1.0-pre --title"));
    ok(&env, &["--yes", "--release"]);
    assert!(env.gh.state.join("v0.1.0.json").exists());
}

#[test]
fn post_release_runs_after_each_release_kind() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
release:
  post_release: ["echo ran >> post.log"]
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/demo.bin"]
    assets: ["dist/*.bin"]
"#,
    );
    fs::write(env.work.join(".gitignore"), "dist/\npost.log\n").unwrap();
    git(&env.work, &["add", ".gitignore"]);
    git(&env.work, &["commit", "-q", "-m", "ignore"]);
    simplified(&env.work);
    git(&env.work, &["push", "-q"]);
    let runs = || fs::read_to_string(env.work.join("post.log")).unwrap_or_default().lines().count();

    // Dry-run and build-only don't run it.
    let out = ok(&env, &["--dry-run"]);
    assert!(out.contains("[dry-run] echo ran >> post.log"), "{out}");
    ok(&env, &["--build-only"]);
    assert_eq!(runs(), 0);

    ok(&env, &["--yes"]);
    assert_eq!(runs(), 1);
    ok(&env, &["--rc", "--yes"]);
    assert_eq!(runs(), 2);
    ok(&env, &["--release", "--yes"]);
    assert_eq!(runs(), 3);
}

#[test]
fn failing_post_release_reports_the_published_release() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
release:
  post_release: ["false"]
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/demo.bin"]
    assets: ["dist/*.bin"]
"#,
    );
    let err = fails(&env, &["--yes"]);
    assert!(err.contains("the release stands"), "{err}");
    assert!(env.gh.state.join("v0.1.0-pre.json").exists());
}

/// `release` and `--rc` install the configured binary on this Mac, from the
/// local build or (when CI published it) downloaded from the pre-release;
/// `--release` and `--build-only` don't.
#[test]
fn installs_binaries_after_release_and_rc() {
    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
release:
  install:
    bin_dir: ../bin-out
    binaries:
      - { asset: "demo-mac*.tar.gz", path: demo/bin/demo }
build:
  - kind: commands
    run: ["mkdir -p dist/demo/bin && echo v1 > dist/demo/bin/demo && tar czf dist/demo-macos.tar.gz -C dist demo"]
    assets: ["dist/*.tar.gz"]
"#,
    );
    let installed = env.work.join("../bin-out/demo");
    let out = ok(&env, &["--dry-run"]);
    assert!(out.contains("install demo from demo-mac*.tar.gz into ../bin-out"), "{out}");
    ok(&env, &["--build-only"]);
    assert!(!installed.exists());

    ok(&env, &["--yes"]);
    assert_eq!(fs::read_to_string(&installed).unwrap(), "v1\n");
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(fs::metadata(&installed).unwrap().permissions().mode() & 0o777, 0o755);

    fs::remove_file(&installed).unwrap();
    ok(&env, &["--rc", "--yes"]);
    assert!(installed.exists());
    fs::remove_file(&installed).unwrap();
    ok(&env, &["--release", "--yes"]);
    assert!(!installed.exists(), "--release builds nothing, so installs nothing");
}

/// GitHub starts no build by itself: a tag-push step is refused before the
/// tag is pushed. An artifact without `as:` keeps its file name.
#[test]
fn builds_are_dispatched_only() {
    let env = setup_with(
        "name: Demo\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nbuild:\n  - { kind: github-tag-push, workflow: release.yml }\n",
    );
    assert!(fails(&env, &["--yes"]).contains("`kind: github-tag-push` is gone"));
    assert!(git(&env.remote, &["tag", "-l"]).is_empty(), "no -pre tag pushed");

    let env = setup_with(
        r#"
name: Demo
version: { preset: cargo }
changelog: { wip_marker: WIP }
release: { install: { bin_dir: ../bin-out, binaries: [{ asset: "App-*.AppImage" }] } }
build:
  - kind: github-dispatch
    workflow: build.yml
    artifacts: [{ artifact: app-linux, file: "*.AppImage" }]
"#,
    );
    ok(&env, &["--yes"]);
    let log = gh_log(&env);
    let create = log.lines().find(|l| l.starts_with("release create")).expect("created");
    assert!(create.contains("/App-0.1.0.AppImage"), "{create}");
}

/// One product of a repository with several: `release -C products/p` on
/// main, prefixed tags, no squash, no dev branch, never "Latest".
#[test]
fn trunk_cycle_in_a_product_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let (remote, work, gh) = init_repo(tmp.path());
    let p = work.join("products/p");
    fs::create_dir_all(&p).unwrap();
    fs::create_dir_all(work.join("products/q")).unwrap();
    fs::write(work.join(".gitignore"), "dist/\n").unwrap();
    fs::write(p.join("Cargo.toml"), "[package]\nname = \"p\"\nversion = \"0.1.0\"\n").unwrap();
    fs::write(p.join("CHANGELOG.md"), "# Changelog\n\n## [0.1.0] - WIP\n\n- **Feature** first\n").unwrap();
    fs::write(
        p.join("release.yaml"),
        r#"
name: P
tag_prefix: p-
branching: trunk
maintenance_branches: ["p/*.x"]
version: { preset: cargo }
changelog: { wip_marker: WIP }
next: { bump: patch }
release: { latest: false }
build:
  - kind: commands
    run: ["mkdir -p dist && echo bin > dist/p.bin"]
    assets: ["dist/*.bin"]
"#,
    )
    .unwrap();
    fs::write(work.join("products/q/release.yaml"), "name: Q\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);

    simplified(&work);

    let run = |args: &[&str]| {
        let mut all = vec!["-C", "products/p"];
        all.extend_from_slice(args);
        gh.run(Command::new(env!("CARGO_BIN_EXE_release")).current_dir(&work).args(&all))
    };
    let ok = |args: &[&str]| assert!(run(args).status.success(), "release {args:?} failed");

    // Pre-release from main, with the prefixed tag; the asset is built in the product directory.
    ok(&["--yes"]);
    assert_eq!(git(&remote, &["tag"]), "p-v0.1.0-pre");
    assert!(gh.log().contains("release create p-v0.1.0-pre ") && gh.log().contains("products/p/dist/p.bin"), "{}", gh.log());

    // --rc dates the entry on main.
    ok(&["--yes", "--rc"]);
    let pre_commit = git(&work, &["rev-parse", "p-v0.1.0-pre^{commit}"]);
    assert!(fs::read_to_string(p.join("CHANGELOG.md")).unwrap().contains("## [0.1.0] - 20"));

    // Main moves on (another product) before the promotion.
    fs::write(work.join("products/q/x.txt"), "q\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "work on q"]);
    git(&work, &["push", "-q"]);

    // --release: the real tag on the pre-release's commit, no merge commit, not "Latest".
    ok(&["--yes", "--release"]);
    assert_eq!(git(&remote, &["tag"]), "p-v0.1.0");
    assert_eq!(git(&remote, &["rev-parse", "p-v0.1.0^{commit}"]), pre_commit);
    assert_eq!(git(&remote, &["log", "-1", "--format=%s", "main"]), "work on q");
    assert!(gh.log().contains("release edit p-v0.1.0-pre --tag p-v0.1.0"));
    assert!(gh.log().contains("--latest=false"));
    assert_eq!(git(&work, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");

    // --next bumps on main; no branch is cut. The work on q is not simplified
    // yet: the tag stays.
    let tag = git(&work, &["rev-parse", "simplified"]);
    ok(&["--yes", "--next"]);
    assert_eq!(git(&work, &["rev-parse", "simplified"]), tag);
    assert_eq!(git(&work, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");
    assert!(fs::read_to_string(p.join("Cargo.toml")).unwrap().contains("version = \"0.1.1\""));
    assert_eq!(git(&remote, &["log", "-1", "--format=%s", "main"]), "Bump P version to 0.1.1");
    assert_eq!(git(&remote, &["branch", "--list"]).lines().count(), 1);

    // A feature branch is not a release branch; a maintenance branch is.
    git(&work, &["checkout", "-q", "-b", "feature"]);
    git(&work, &["push", "-q", "-u", "origin", "feature"]);
    assert!(!run(&["--yes", "--dry-run"]).status.success());
    git(&work, &["checkout", "-q", "-b", "p/0.1.x"]);
    let cl = fs::read_to_string(p.join("CHANGELOG.md")).unwrap().replace("## [0.1.1] - WIP\n", "## [0.1.1] - WIP\n\n- **Fix** one\n");
    fs::write(p.join("CHANGELOG.md"), cl).unwrap();
    git(&work, &["commit", "-q", "-am", "fix"]);
    git(&work, &["push", "-q", "-u", "origin", "p/0.1.x"]);
    assert!(run(&["--yes", "--dry-run"]).status.success());
}

/// `--rc` wants the local tag `simplified` on HEAD, ReleaseIt's own commits
/// aside; `--mark-simplified` puts it there, as `--next` does.
#[test]
fn a_candidate_wants_a_current_simplified_tag() {
    let env = setup();
    let at = |rev: &str| git(&env.work, &["rev-parse", rev]);
    let state = || (git(&env.work, &["for-each-ref"]), git(&env.remote, &["for-each-ref"]), git(&env.work, &["status", "--short"]));
    let refused = |why: &str| {
        let before = state();
        let err = fails(&env, &["--yes", "--rc"]);
        assert!(err.contains(why) && err.contains("release --rc --mark-simplified"), "{err}");
        assert_eq!(state(), before);
    };

    // Behind, missing, on another line of history. Unstaged changes stay.
    git(&env.work, &["commit", "-q", "--allow-empty", "-m", "work"]);
    git(&env.work, &["push", "-q"]);
    fs::write(env.work.join("README.md"), "dirty\n").unwrap();
    refused("the local tag 'simplified' is 1 commit(s) behind");
    git(&env.work, &["tag", "-d", "simplified"]);
    refused("the local tag 'simplified' is missing");
    let other = git(&env.work, &["commit-tree", "-m", "squashed", "-p", "main", "HEAD^{tree}"]);
    git(&env.work, &["tag", "simplified", &other]);
    refused("is not in this branch's history");
    git(&env.work, &["checkout", "-q", "README.md"]);

    // A plain pre-release does not ask; the option goes with --rc only.
    ok(&env, &["--yes"]);
    assert_eq!(at("simplified"), other);
    fails(&env, &["--yes", "--mark-simplified"]);

    // The option moves the tag, past the date's commit; a dry run does not.
    let out = ok(&env, &["--dry-run", "--rc", "--mark-simplified"]);
    assert!(out.contains("[dry-run] git tag -f simplified HEAD"), "{out}");
    assert_eq!(at("simplified"), other);
    ok(&env, &["--yes", "--rc", "--mark-simplified"]);
    assert_eq!(at("simplified"), at("HEAD"));
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");

    // Reopened and dated again: no work to simplify.
    let tag = at("simplified");
    ok(&env, &["--yes", "--reopen"]);
    ok(&env, &["--yes", "--rc"]);
    assert_eq!(at("simplified"), tag);

    // --next: the start of the new version, on its branch.
    ok(&env, &["--yes", "--release"]);
    ok(&env, &["--yes", "--next"]);
    assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.1");
    assert_eq!(at("simplified"), at("HEAD"));
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0");
}

/// A candidate CI did not finish is gone on with under the same rule.
#[test]
fn going_on_with_a_candidate_wants_the_simplified_tag() {
    let env = setup_with(DISPATCH_YAML);
    fs::write(env.gh.state.join("fail-v0.1.0-pre"), "").unwrap();
    fails(&env, &["--yes", "--rc"]);
    fs::remove_file(env.gh.state.join("fail-v0.1.0-pre")).unwrap();
    git(&env.work, &["tag", "-d", "simplified"]);
    assert!(fails(&env, &["--yes", "--rc"]).contains("the local tag 'simplified' is missing"));
    let out = ok(&env, &["--yes", "--rc", "--mark-simplified"]);
    assert!(out.contains("was begun but not finished"), "{out}");
    assert_eq!(git(&env.work, &["rev-parse", "simplified"]), git(&env.work, &["rev-parse", "HEAD"]));
    git(&env.work, &["tag", "-d", "simplified"]);
    assert!(ok(&env, &["--yes", "--rc"]).contains("nothing to do"));
}

/// `publish: none`: the tags are the releases, GitHub is never asked.
#[test]
fn unpublished_releases_are_only_tags() {
    let env = setup_with(
        "name: Demo\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nnext: { bump: patch }\n\
         release:\n  publish: none\n  post_release: [\"echo ran >> ../post\"]\n",
    );
    assert!(fails(&env, &["--yes", "--release"]).contains("still open"));
    ok(&env, &["--dry-run"]);
    assert_eq!(git(&env.remote, &["tag"]), "");

    ok(&env, &["--yes"]);
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");
    assert!(ok(&env, &["--yes"]).contains("pre-released as it is"));

    ok(&env, &["--yes", "--rc"]);
    assert_eq!(git(&env.remote, &["rev-parse", "v0.1.0-pre"]), git(&env.work, &["rev-parse", "HEAD"]));

    ok(&env, &["--dry-run", "--release"]);
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0-pre");
    ok(&env, &["--yes", "--release"]);
    assert_eq!(git(&env.remote, &["tag"]), "v0.1.0");
    assert_eq!(git(&env.remote, &["rev-parse", "v0.1.0"]), git(&env.remote, &["rev-parse", "main"]));
    assert!(ok(&env, &["--yes", "--release"]).contains("is released; nothing to do"));
    assert_eq!(fs::read_to_string(env.work.join("../post")).unwrap(), "ran\n".repeat(3));

    ok(&env, &["--yes", "--next"]);
    assert_eq!(git(&env.work, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.1");
    assert_eq!(gh_log(&env), "");
}

#[test]
fn an_unpublished_release_needs_its_pre_tag() {
    let env = setup_with("name: Demo\nversion: { preset: cargo }\nrelease: { publish: none }\n");
    let cl = env.work.join("CHANGELOG.md");
    fs::write(&cl, fs::read_to_string(&cl).unwrap().replace("WIP", "2026-01-01")).unwrap();
    git(&env.work, &["commit", "-qam", "date"]);
    git(&env.work, &["push", "-q"]);
    assert!(fails(&env, &["--yes", "--release"]).contains("origin has no tag 'v0.1.0-pre'"));
}
