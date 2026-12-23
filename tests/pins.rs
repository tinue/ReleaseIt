//! Pins, their guards, "what was built is what is released", and the train:
//! throwaway repositories with bare origins and a fake `gh`.

mod common;

use common::{FAKE_GH, FakeGh, git, simplified};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct World {
    tmp: tempfile::TempDir,
    gh: FakeGh,
}

impl World {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let gh = FakeGh::install(tmp.path(), FAKE_GH);
        World { tmp, gh }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.tmp.path().join(name)
    }

    /// A bare repository `<name>.git` with commits tagged `tags`.
    fn upstream(&self, name: &str, format: &str, tags: &[&str]) -> PathBuf {
        let bare = self.path(&format!("{name}.git"));
        let src = self.path(&format!("{name}-src"));
        let fmt = format!("--object-format={format}");
        git(
            self.tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                &fmt,
                "-b",
                "main",
                bare.to_str().unwrap(),
            ],
        );
        git(
            self.tmp.path(),
            &["init", "-q", &fmt, "-b", "main", src.to_str().unwrap()],
        );
        git(&src, &["config", "user.email", "t@example.com"]);
        git(&src, &["config", "user.name", "Test"]);
        for t in tags {
            fs::write(src.join("f"), t).unwrap();
            git(&src, &["add", "f"]);
            git(&src, &["commit", "-q", "-m", t]);
            git(&src, &["tag", t]);
        }
        git(
            &src,
            &["push", "-q", "--tags", bare.to_str().unwrap(), "main"],
        );
        bare
    }

    /// `gh release list -R repo` answers these (tag, is_prerelease).
    fn releases(&self, repo: &str, list: &[(&str, bool)]) {
        let items: Vec<String> = list
            .iter()
            .map(|(t, p)| format!("{{\"tagName\":\"{t}\",\"isPrerelease\":{p}}}"))
            .collect();
        fs::write(
            self.gh
                .state
                .join(format!("list-{}.json", repo.replace('/', "_"))),
            format!("[{}]", items.join(",")),
        )
        .unwrap();
    }

    /// A project `name` (bare origin `<name>-origin.git`, clone `name`) on
    /// dev-0.1.0 with `yaml` and `files`.
    fn project(&self, name: &str, yaml: &str, files: &[(&str, &str)]) -> PathBuf {
        self.project_in("sha1", name, yaml, files)
    }

    /// `project` in a repository of the object format `format`.
    fn project_in(&self, format: &str, name: &str, yaml: &str, files: &[(&str, &str)]) -> PathBuf {
        let remote = self.path(&format!("{name}-origin.git"));
        let work = self.path(name);
        let fmt = format!("--object-format={format}");
        git(
            self.tmp.path(),
            &[
                "init",
                "-q",
                "--bare",
                &fmt,
                "-b",
                "main",
                remote.to_str().unwrap(),
            ],
        );
        git(
            self.tmp.path(),
            &[
                "clone",
                "-q",
                remote.to_str().unwrap(),
                work.to_str().unwrap(),
            ],
        );
        git(&work, &["config", "user.email", "t@example.com"]);
        git(&work, &["config", "user.name", "Test"]);
        git(&work, &["checkout", "-q", "-b", "main"]);
        fs::write(work.join("README.md"), "x\n").unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "init"]);
        git(&work, &["push", "-q", "-u", "origin", "main"]);
        git(&work, &["checkout", "-q", "-b", "dev-0.1.0"]);
        fs::write(
            work.join("Cargo.toml"),
            format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        )
        .unwrap();
        fs::write(
            work.join("CHANGELOG.md"),
            "# Changelog\n\n## [0.1.0] - WIP\n\n- **Feature** first\n",
        )
        .unwrap();
        fs::write(work.join("release.yaml"), yaml).unwrap();
        for (f, text) in files {
            fs::write(work.join(f), text).unwrap();
        }
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", "dev"]);
        git(&work, &["push", "-q", "-u", "origin", "dev-0.1.0"]);
        simplified(&work);
        work
    }

    fn release(&self, dir: &Path, args: &[&str]) -> Output {
        self.gh.run(
            Command::new(env!("CARGO_BIN_EXE_release"))
                .current_dir(dir)
                .args(args),
        )
    }

    fn ok(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.release(dir, args);
        assert!(out.status.success(), "release {args:?} failed");
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)
    }

    fn fails(&self, dir: &Path, args: &[&str]) -> String {
        let out = self.release(dir, args);
        assert!(!out.status.success(), "release {args:?} succeeded");
        String::from_utf8_lossy(&out.stderr).into_owned()
    }

    /// `ok`, with the train file next to the projects.
    fn train_ok(&self, dir: &Path, args: &[&str]) -> String {
        self.ok(dir, &[args, &["-f", self.path("release-train.yaml").to_str().unwrap()]].concat())
    }

    fn train_fails(&self, dir: &Path, args: &[&str]) -> String {
        self.fails(dir, &[args, &["-f", self.path("release-train.yaml").to_str().unwrap()]].concat())
    }

    /// A repository without releases.
    fn site(&self) -> PathBuf {
        let site = self.path("site");
        fs::create_dir_all(&site).unwrap();
        git(&site, &["init", "-q", "-b", "main"]);
        git(&site, &["remote", "add", "origin", self.path("site-origin.git").to_str().unwrap()]);
        site
    }
}

/// A release.yaml with one pin `up` on `remote`, written into deps.txt.
fn pinned_yaml(name: &str, remote: &Path, prefix: &str) -> String {
    format!(
        r#"
name: {name}
version: {{ preset: cargo }}
changelog: {{ wip_marker: WIP }}
next: {{ bump: patch }}
pins:
  - name: up
    repo: me/up
    tag_prefix: "{prefix}"
    remote: {remote}
    read: {{ file: deps.txt, regex: '^up=(\S+)' }}
    update: printf 'up=%s\ncommit=%s\n' {{tag}} {{commit}} > deps.txt
    files: [deps.txt]
"#,
        remote = remote.display()
    )
}

/// `yaml` whose pin also records the commit (`read.commit`).
fn by_commit(yaml: &str) -> String {
    yaml.replace("regex: '^up=(\\S+)' }", "regex: '^up=(\\S+)', commit: '(?m)^commit=(\\S+)' }")
}

/// `yaml` whose pin names the build: commit, and any `asset=` lines.
fn by_build(yaml: &str) -> String {
    by_commit(yaml)
        .replace("    read: {", "    by: build\n    read: {")
        .replace("commit=(\\S+)' }", "commit=(\\S+)', assets: '(?m)^asset=(\\S+)' }")
        .replace("'up=%s\\ncommit=%s\\n' {tag} {commit} >", "'up=%s\\ncommit=%s\\nasset=%s\\nfrom=%s\\n' {tag} {commit} \"$(cat ../asset)\" {from} >")
}

#[test]
fn a_pre_release_pin_is_refused_at_rc_and_re_pinned() {
    let w = World::new();
    let up = w.upstream("up", "sha1", &["v1.0.0", "v1.1.0-pre"]);
    w.releases("me/up", &[("v1.0.0", false), ("v1.1.0-pre", true)]);
    let work = w.project(
        "demo",
        &pinned_yaml("Demo", &up, ""),
        &[("deps.txt", "up=v1.1.0-pre\n")],
    );

    let pins = w.ok(&work, &["pins"]);
    assert!(
        pins.contains("v1.1.0-pre") && pins.contains("latest v1.0.0") && pins.contains("PRE"),
        "{pins}"
    );

    // A plain pre-release only warns; a release candidate refuses.
    assert!(
        w.ok(&work, &["--yes"])
            .contains("Warning: pin up is the pre-release v1.1.0-pre")
    );
    assert!(
        w.fails(&work, &["--yes", "--rc"])
            .contains("pin up is the pre-release v1.1.0-pre")
    );

    // A tag that is not there is refused, and nothing is committed.
    let head = git(&work, &["rev-parse", "HEAD"]);
    assert!(
        w.fails(&work, &["pin", "up", "v9.9.9"])
            .contains("has no tag v9.9.9")
    );
    assert_eq!(git(&work, &["rev-parse", "HEAD"]), head);

    // Default: the newest final release; committed and pushed.
    w.ok(&work, &["pin", "up"]);
    let deps = fs::read_to_string(work.join("deps.txt")).unwrap();
    let commit = git(&up, &["rev-parse", "v1.0.0^{commit}"]);
    assert_eq!(deps, format!("up=v1.0.0\ncommit={commit}\n"));
    assert_eq!(
        git(&work, &["log", "-1", "--format=%s", "origin/dev-0.1.0"]),
        "Pin up to v1.0.0"
    );
    assert!(
        w.ok(&work, &["pin", "up"])
            .contains("already pinned to v1.0.0")
    );
    w.ok(&work, &["--yes", "--rc"]);
    w.ok(&work, &["--yes", "--release"]);
}

#[test]
fn an_update_that_strays_commits_nothing() {
    let w = World::new();
    let up = w.upstream("up", "sha1", &["v1.0.0"]);
    let yaml = pinned_yaml("Demo", &up, "").replace("> deps.txt", "> deps.txt; echo x > other.txt");
    let work = w.project("demo", &yaml, &[("deps.txt", "up=v0.9.0\n")]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    assert!(
        w.fails(&work, &["pin", "up", "v1.0.0"])
            .contains("outside `files` (other.txt)")
    );
    assert_eq!(git(&work, &["rev-parse", "HEAD"]), head);
}

#[test]
fn a_sha256_upstream_gives_its_64_digit_commit() {
    let w = World::new();
    let up = w.upstream("up", "sha256", &["v2.0.0"]);
    let work = w.project(
        "demo",
        &pinned_yaml("Demo", &up, ""),
        &[("deps.txt", "up=v1.0.0\n")],
    );
    w.ok(&work, &["pin", "up", "v2.0.0"]);
    let deps = fs::read_to_string(work.join("deps.txt")).unwrap();
    let commit = deps
        .lines()
        .nth(1)
        .unwrap()
        .strip_prefix("commit=")
        .unwrap();
    assert_eq!(commit.len(), 64, "{deps}");
    assert_eq!(commit, git(&up, &["rev-parse", "v2.0.0^{commit}"]));
}

#[test]
fn a_sha256_project_releases() {
    let w = World::new();
    let up = w.upstream("up", "sha1", &["v1.0.0"]);
    let work = w.project_in(
        "sha256",
        "demo",
        &pinned_yaml("Demo", &up, ""),
        &[("deps.txt", "up=v1.0.0\n")],
    );
    assert_eq!(git(&work, &["rev-parse", "--show-object-format"]), "sha256");
    w.ok(&work, &["--yes", "--rc"]);
    w.ok(&work, &["--yes", "--release"]);
    assert_eq!(
        git(&work, &["ls-remote", "--tags", "origin"])
            .split_whitespace()
            .next()
            .unwrap()
            .len(),
        64
    );
}

#[test]
fn release_refuses_what_was_not_built() {
    let w = World::new();
    let yaml = "name: Demo\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nnext: { bump: patch }\n";
    let work = w.project("demo", yaml, &[]);
    w.ok(&work, &["--yes", "--rc"]);
    fs::write(work.join("late.txt"), "after the build\n").unwrap();
    git(&work, &["add", "late.txt"]);
    git(&work, &["commit", "-q", "-m", "late"]);
    simplified(&work);
    git(&work, &["push", "-q"]);
    let err = w.fails(&work, &["--yes", "--release"]);
    assert!(
        err.contains("has changed since v0.1.0-pre was built") && err.contains("late.txt"),
        "{err}"
    );
    // Re-cut, and it goes.
    w.ok(&work, &["--yes", "--rc"]);
    w.ok(&work, &["--yes", "--release"]);
}

/// Two projects: `up` (tags "up-v…") and `down`, which pins it.
fn two_projects(w: &World) -> (PathBuf, PathBuf) {
    let up_yaml = "name: Up\ntag_prefix: up-\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nnext: { bump: patch }\n";
    let up = w.project("up", up_yaml, &[]);
    let up_origin = w.path("up-origin.git");
    let down = w.project(
        "down",
        &pinned_yaml("Down", &up_origin, "up-"),
        &[("deps.txt", "up=up-v0.0.9\n")],
    );
    // The tag down pins today.
    git(&up, &["tag", "up-v0.0.9", "main"]);
    git(&up, &["push", "-q", "origin", "up-v0.0.9"]);
    (up, down)
}

fn has_tag(work: &Path, tag: &str) -> bool {
    git(work, &["ls-remote", "--tags", "origin"]).lines().any(|l| l.ends_with(&format!("refs/tags/{tag}")))
}

/// `--rc`, then `--release`: upstreams first, the downstream pinned to the
/// candidate and then, built again, to the release.
#[test]
fn the_train_releases_upstreams_first() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    // Listed downstream first: the pins decide the order.
    let train = "members:\n  - { name: down, path: down }\n  - { name: up, path: up }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    let base = w.path("");

    let status = w.ok(&base, &["train", "status"]);
    assert!(status.find("\nup 0.1.0  (").unwrap() < status.find("\ndown 0.1.0  (").unwrap(), "{status}");
    assert!(status.contains("not released, no pre-release yet") && status.contains("waits for up: pre-release it first"), "{status}");

    // No candidates yet: both are named, nothing starts.
    let err = w.train_fails(&down, &["--yes", "train", "--release"]);
    assert!(err.contains("up: 0.1.0 has no release candidate") && err.contains("down: 0.1.0 has no release candidate"), "{err}");

    let dry = w.train_ok(&down, &["--dry-run", "train", "--rc"]);
    assert!(dry.contains("down: pin up to up-v0.1.0-pre; release candidate v0.1.0-pre"), "{dry}");
    let out = w.train_ok(&down, &["--yes", "train", "--rc"]);
    assert!(out.contains("Release candidates: up up-v0.1.0-pre, down v0.1.0-pre."), "{out}");
    assert!(!has_tag(&up, "up-v0.1.0") && !has_tag(&down, "v0.1.0"));
    let again = w.train_ok(&down, &["--yes", "train", "--rc"]);
    assert!(again.contains("Skipped: up (release candidate up-v0.1.0-pre is current), down ("), "{again}");
    // By hand it is not released on a pre-release.
    assert!(w.fails(&down, &["--yes", "--release"]).contains("pin up is the pre-release"));

    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, down v0.1.0."), "{out}");
    // --yes starts no next version: it names the command.
    assert!(out.contains("not started under --yes:  release train --next"), "{out}");
    assert!(has_tag(&up, "up-v0.1.0") && has_tag(&down, "v0.1.0"));
    let commit = remote_commit(&up, "up-v0.1.0");
    assert_eq!(fs::read_to_string(down.join("deps.txt")).unwrap(), format!("up=up-v0.1.0\ncommit={commit}\n"));
    // Done: nothing is left.
    let again = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(again.contains("Released: nothing. Skipped: up (released, nothing new), down (released, nothing new)."), "{again}");

    // The next versions, then nothing in them yet.
    let out = w.train_ok(&down, &["--yes", "train", "--next"]);
    assert!(out.contains("Next version: up, down"), "{out}");
    for dir in [&up, &down] {
        assert_eq!(git(dir, &["rev-parse", "--abbrev-ref", "HEAD"]), "dev-0.1.1");
    }
    assert!(w.train_ok(&down, &["--yes", "train", "--next"]).contains("None of them is released"));
    let out = w.train_ok(&down, &["--yes", "train"]);
    assert!(out.contains("Skipped: up (0.1.1 is empty), down (0.1.1 is empty)"), "{out}");
}

/// Every member whose tag `simplified` is not current is named before
/// anything starts. The train's own pin commits don't outdate it.
#[test]
fn a_train_of_candidates_wants_the_simplified_tags() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    git(&up, &["tag", "-d", "simplified"]);
    git(&down, &["commit", "-q", "--allow-empty", "-m", "more"]);
    git(&down, &["push", "-q"]);
    let err = w.train_fails(&down, &["--yes", "train", "--rc"]);
    assert!(err.contains("up: the local tag 'simplified' is missing") && err.contains("down: the local tag 'simplified' is 1 commit(s) behind"), "{err}");
    assert!(!has_tag(&up, "up-v0.1.0-pre"));
    for args in [&["train", "--mark-simplified"][..], &["train", "--next", "--mark-simplified"]] {
        assert!(w.train_fails(&down, args).contains("goes with --rc or --release"));
    }
    w.train_ok(&down, &["--yes", "train", "--rc", "--mark-simplified"]);
    for dir in [&up, &down] {
        assert_eq!(git(dir, &["rev-parse", "simplified"]), git(dir, &["rev-parse", "HEAD"]));
    }
    let tag = git(&down, &["rev-parse", "simplified"]);
    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, down v0.1.0."), "{out}");
    assert_eq!(git(&down, &["rev-parse", "simplified"]), tag);
}

/// The second member fails; the same command goes on there.
#[test]
fn a_train_that_stopped_goes_on() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    let fail = w.gh.state.join("fail-v0.1.0-pre");
    for mode in [&["--yes", "train"][..], &["--yes", "train", "--rc"]] {
        fs::write(&fail, "").unwrap();
        // A commit, so that there is something to build each time.
        git(&down, &["commit", "-q", "--allow-empty", "-m", "more"]);
        simplified(&down);
        git(&down, &["push", "-q"]);
        let _ = fs::remove_file(w.gh.state.join("v0.1.0-pre.json"));
        let err = w.train_fails(&down, mode);
        assert!(err.contains("the train stopped at down") && err.contains("again, in the same directory, goes on from there"), "{err}");
        assert!(has_tag(&down, "v0.1.0-pre"), "the tag alone is no proof");
        fs::remove_file(&fail).unwrap();
        let out = w.train_ok(&down, mode);
        assert!(out.contains(" down v0.1.0-pre.") && out.contains("Skipped: up ("), "{out}");
    }
    // `--release`: up is out, down is re-pinned to it and not built.
    fs::write(w.gh.state.join("fail-edit"), "").unwrap();
    w.train_fails(&down, &["--yes", "train", "--release"]);
    assert!(w.train_fails(&down, &["--yes", "train"]).contains("up: the release of 0.1.0 was interrupted"));
    fs::remove_file(w.gh.state.join("fail-edit")).unwrap();
    w.train_ok(&down, &["--yes", "train", "--release", "--only", "up"]);
    assert!(has_tag(&up, "up-v0.1.0") && !has_tag(&down, "v0.1.0"));
    w.ok(&down, &["--yes", "pin", "up", "up-v0.1.0"]);
    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: down v0.1.0. Skipped: up (released, nothing new)"), "{out}");
}

/// A released member below something new is reported, with the steps to take,
/// and nothing is changed; with them taken the train runs.
#[test]
fn a_released_member_needs_a_version_for_a_new_upstream() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    w.train_ok(&down, &["--yes", "train", "--release"]);
    w.ok(&up, &["--yes", "--next"]);
    notes(&up, ".", "up: more");

    let err = w.train_fails(&down, &["--yes", "train"]);
    assert!(err.contains("the train does not start; nothing was changed"), "{err}");
    assert!(err.contains("down: up 0.1.1 is in this train, but down has no version to take it"), "{err}");
    assert!(err.contains("--next\n") && err.contains("- **up 0.1.1**"), "{err}");
    assert!(!has_tag(&up, "up-v0.1.1-pre"));
    let out = w.train_ok(&down, &["--yes", "train", "--skip", "down"]);
    assert!(out.contains("Warning: down is left out and does not get up 0.1.1"), "{out}");

    w.ok(&down, &["--yes", "--next"]);
    assert!(w.train_fails(&down, &["--yes", "train"]).contains("0.1.1 is started, its CHANGELOG entry is empty"));
    notes(&down, ".", "up 0.1.1");
    let out = w.train_ok(&down, &["--yes", "train"]);
    assert!(out.contains("Pre-released: down v0.1.1-pre. Skipped: up (pre-release up-v0.1.1-pre is current)"), "{out}");
}

/// Committed after the release, `--next` forgotten: an error, and `--next`
/// brings the commits over.
#[test]
fn work_after_a_release_is_not_left_out_silently() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    w.train_ok(&down, &["--yes", "train", "--release"]);
    fs::write(up.join("late.txt"), "x").unwrap();
    git(&up, &["add", "."]);
    git(&up, &["commit", "-q", "-m", "late"]);
    git(&up, &["commit", "-q", "--allow-empty", "-m", "build again"]);
    git(&up, &["push", "-q"]);
    // Not committed yet: on top of the picked commits again afterwards.
    fs::write(up.join("late.txt"), "y").unwrap();
    git(&up, &["stash", "-q"]);
    let err = w.train_fails(&down, &["--yes", "train"]);
    git(&up, &["stash", "pop", "-q"]);
    assert!(err.contains("up: 0.1.0 is released, but 1 file(s) changed since"), "{err}");
    let out = w.ok(&up, &["--yes", "--next"]);
    assert!(!out.contains("Warning"), "{out}");
    assert_eq!(git(&up, &["log", "-2", "--format=%s", "origin/dev-0.1.1"]), "build again\nlate");
    assert_eq!(git(&up, &["show", "origin/dev-0.1.1:late.txt"]), "x");
    assert_eq!(fs::read_to_string(up.join("late.txt")).unwrap(), "y");
    // The late commits are still to be simplified.
    assert_eq!(git(&up, &["rev-parse", "simplified"]), git(&up, &["rev-parse", "HEAD~2"]));
    // Another checkout of the old branch is behind.
    git(&up, &["checkout", "-q", "--", "."]);
    git(&up, &["checkout", "-q", "dev-0.1.0"]);
    assert!(w.train_fails(&down, &["--yes", "train"]).contains("but origin has dev-0.1.1 already"));
}

/// Late commits that conflict with the new branch: all of them stay behind,
/// the version is started anyway, and the command is named.
#[test]
fn late_commits_that_conflict_are_left_to_the_user() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    w.train_ok(&down, &["--yes", "train", "--release"]);
    fs::write(up.join("late.txt"), "x").unwrap();
    git(&up, &["add", "."]);
    git(&up, &["commit", "-q", "-m", "late"]);
    // A section by hand, where `--next` inserts its own.
    let text = fs::read_to_string(up.join("CHANGELOG.md")).unwrap();
    let (title, rest) = text.split_once('\n').unwrap();
    fs::write(up.join("CHANGELOG.md"), format!("{title}\n\n## [0.2.0] - by hand\n{rest}")).unwrap();
    git(&up, &["commit", "-q", "-am", "section by hand"]);
    git(&up, &["push", "-q"]);
    let out = w.ok(&up, &["--yes", "--next"]);
    let range = out.split("Bring them over:  git cherry-pick ").nth(1).expect("cherry-pick").lines().next().unwrap();
    assert_eq!(git(&up, &["rev-list", "--count", range]), "2");
    assert_eq!(git(&up, &["status", "--porcelain"]), "");
    assert!(!up.join("late.txt").exists());
    assert_eq!(git(&up, &["rev-parse", "HEAD"]), git(&up, &["rev-parse", "origin/dev-0.1.1"]));
    assert_eq!(git(&up, &["rev-parse", "HEAD"]), git(&up, &["rev-parse", "simplified"]));
}

/// The same train file is found from everywhere: above, from a product
/// directory, and through `train:` from another repository.
#[test]
fn the_train_file_is_found_from_every_member() {
    let w = World::new();
    let work = vendored_products(&w);
    let file = "members:\n  - { name: a, path: products/a }\n  - { name: b, path: products/b }\n  - { name: up, path: ../up }\n";
    fs::write(work.join("release-train.yaml"), file).unwrap();
    let up = w.path("up");
    let train = |path: &str| {
        let yaml = fs::read_to_string(up.join("release.yaml")).unwrap();
        let yaml: String = yaml.lines().filter(|l| !l.starts_with("train:")).map(|l| format!("{l}\n")).collect();
        fs::write(up.join("release.yaml"), format!("{yaml}train: {path}\n")).unwrap();
    };
    assert!(w.fails(&up, &["train", "status"]).contains("Give it with -f FILE"));
    train("../mono/release-train.yaml");
    // up's release.yaml is not committed: shown in full, and exit code 1.
    let status = |dir: &Path, more: &[&str]| {
        let out = w.release(dir, &[&["train", "status"], more].concat());
        assert_eq!(out.status.code(), Some(1));
        String::from_utf8(out.stdout).unwrap()
    };
    let expected: Vec<String> = status(&work, &[]).lines().skip(1).map(String::from).collect();
    assert!(expected.iter().any(|l| l.starts_with("up 0.1.0  (")), "{expected:?}");
    for dir in [work.join("products/a"), work.join("vendor/lib"), up.clone()] {
        let out = status(&dir, &[]);
        assert!(out.lines().next().unwrap().ends_with("/mono/release-train.yaml"), "{out}");
        assert_eq!(out.lines().skip(1).collect::<Vec<_>>(), expected);
    }
    assert!(String::from_utf8(w.release(w.tmp.path(), &["-C", "up", "train", "status"]).stdout).unwrap().contains("up 0.1.0  ("));

    // Wrong ways.
    train("../nowhere.yaml");
    assert!(w.fails(&up, &["train", "status"]).contains("train: ../nowhere.yaml does not exist"));
    fs::write(w.path("other.yaml"), "members:\n  - { name: a, path: mono/products/a }\n").unwrap();
    train("../other.yaml");
    assert!(w.fails(&up, &["train", "status"]).contains("other.yaml, which does not list this project"));
    status(&up, &["-f", "../mono/release-train.yaml"]);
}

#[test]
fn the_old_forms_name_the_new_ones() {
    let w = World::new();
    pre_train(&w);
    let base = w.path("");
    assert!(w.fails(&base, &["train", "run"]).contains("`release train --rc` makes the release candidates"));
    assert!(w.fails(&base, &["--yes", "train", "run", "--pre", "--from", "x"]).contains("is now `release train`"));
    assert!(w.fails(&base, &["train", "local", "--check"]).contains("is now `release train --local`"));
    // Not a pre-release train.
    assert!(w.fails(&base, &["--yes", "--rc", "train"]).contains("release train --rc"));
    assert!(w.fails(&base, &["train", "--rc", "--release"]).contains("cannot be used with"));
    assert!(w.fails(&base, &["train", "--check"]).contains("go with --local"));
}

#[test]
fn a_member_without_releases_is_only_told() {
    let w = World::new();
    let (up, _down) = two_projects(&w);
    let site = w.site();
    fs::write(site.join("pins.txt"), "up=up-v0.0.9\n").unwrap();
    let train = format!(
        "members:\n  - {{ name: up, path: up }}\n  - name: site\n    path: site\n    release: false\n    pins:\n      \
         - {{ name: up, repo: me/up, tag_prefix: up-, remote: {}, read: {{ file: pins.txt, regex: '^up=(\\S+)' }}, \
         update: 'echo up={{tag}} > pins.txt', files: [pins.txt] }}\n",
        w.path("up-origin.git").display()
    );
    fs::write(w.path("release-train.yaml"), train).unwrap();
    assert!(w.train_ok(&up, &["--yes", "train", "--rc"]).contains("site (no release of its own)"));
    let out = w.train_ok(&up, &["--yes", "train", "--release"]);
    assert!(out.contains("site: not changed by the train") && out.contains("echo up=up-v0.1.0 > pins.txt"), "{out}");
    assert_eq!(fs::read_to_string(site.join("pins.txt")).unwrap(), "up=up-v0.0.9\n");
}

#[test]
fn pin_only_members_are_pinned_not_released() {
    let w = World::new();
    let (up, down) = two_projects(&w);
    let train = "groups:\n  downstream: [down]\nmembers:\n  - { name: up, path: up }\n  - { name: down, path: down }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    assert!(w.train_fails(&down, &["train", "--pin-only", "dow"]).contains("no member or group `dow`"));
    w.train_ok(&down, &["--yes", "train", "--rc", "--only", "up"]);
    let out = w.train_ok(&down, &["--yes", "train", "--release", "--pin-only", "downstream"]);
    assert!(out.contains("down: pin up to up-v0.1.0; no release (pin only)") && out.contains("Only pinned: down."), "{out}");
    assert!(has_tag(&up, "up-v0.1.0") && !has_tag(&down, "v0.1.0"));
    assert!(fs::read_to_string(down.join("deps.txt")).unwrap().starts_with("up=up-v0.1.0\n"));
    assert_eq!(git(&down, &["log", "-1", "--format=%s", "origin/dev-0.1.0"]), "Pin up to up-v0.1.0");
    assert!(w.train_ok(&down, &["--yes", "train", "--release", "--pin-only", "down"]).contains("down: nothing to do (nothing to pin"));
}

#[test]
fn a_cycle_is_named() {
    let w = World::new();
    let (up, _down) = two_projects(&w);
    // up pins down back.
    let cyc = format!(
        "name: Up\ntag_prefix: up-\nversion: {{ preset: cargo }}\nchangelog: {{ wip_marker: WIP }}\nnext: {{ bump: patch }}\n\
         pins:\n  - name: down\n    repo: me/down\n    remote: {}\n    read: {{ file: back.txt, regex: '^down=(\\S+)' }}\n    \
         update: 'true'\n    files: [back.txt]\n",
        w.path("down-origin.git").display()
    );
    fs::write(up.join("release.yaml"), cyc).unwrap();
    fs::write(
        w.path("release-train.yaml"),
        "members:\n  - { name: up, path: up }\n  - { name: down, path: down }\n",
    )
    .unwrap();
    let err = w.fails(&w.path(""), &["train", "status"]);
    assert!(err.contains("cycle among: up, down"), "{err}");
}

/// A repository `mono` with two trunk products `a` and `b` at 0.1.0 that pin
/// the member `up`'s releases into one vendored file, vendor/lib/TAG (v1.0.0).
fn vendored_products(w: &World) -> PathBuf {
    // The upstream is a member: released in the train, v0.1.0.
    let up_yaml = "name: Up\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nnext: { bump: patch }\n";
    w.project("up", up_yaml, &[]);
    let up = w.path("up-origin.git");
    let remote = w.path("mono-origin.git");
    let work = w.path("mono");
    git(w.tmp.path(), &["init", "-q", "--bare", "-b", "main", remote.to_str().unwrap()]);
    git(w.tmp.path(), &["clone", "-q", remote.to_str().unwrap(), work.to_str().unwrap()]);
    git(&work, &["config", "user.email", "t@example.com"]);
    git(&work, &["config", "user.name", "Test"]);
    git(&work, &["checkout", "-q", "-b", "main"]);
    fs::create_dir_all(work.join("vendor/lib")).unwrap();
    fs::write(work.join("vendor/lib/TAG"), "v1.0.0\n").unwrap();
    fs::write(work.join("vendor/lib/COMMIT"), "0000\n").unwrap();
    for p in ["a", "b"] {
        let dir = work.join("products").join(p);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("Cargo.toml"), format!("[package]\nname = \"{p}\"\nversion = \"0.1.0\"\n")).unwrap();
        fs::write(dir.join("CHANGELOG.md"), "# Changelog\n\n## [0.1.0] - WIP\n\n- **Feature** first\n").unwrap();
        fs::write(
            dir.join("release.yaml"),
            format!(
                "name: {p}\ntag_prefix: {p}-\nbranching: trunk\nversion: {{ preset: cargo }}\n\
                 changelog: {{ wip_marker: WIP }}\nnext: {{ bump: patch }}\nrelease: {{ latest: false }}\n\
                 pins:\n  - name: lib\n    repo: me/up\n    remote: {}\n\
                 \x20   read: {{ file: ../../vendor/lib/TAG, regex: '^(\\S+)', commit: '^(\\S+)', commit_file: ../../vendor/lib/COMMIT }}\n\
                 \x20   update: echo {{tag}} > ../../vendor/lib/TAG && echo {{commit}} > ../../vendor/lib/COMMIT\n    files: [../../vendor/lib/]\n",
                up.display()
            ),
        )
        .unwrap();
    }
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    simplified(&work);
    fs::write(
        w.path("release-train.yaml"),
        "members:\n  - { name: a, path: mono/products/a }\n  - { name: b, path: mono/products/b }\n  - { name: up, path: up }\n",
    )
    .unwrap();
    work
}

/// Writes `text` into the open entry of the product at `work`/`dir`, commits, pushes.
fn notes(work: &Path, dir: &str, text: &str) {
    let f = work.join(dir).join("CHANGELOG.md");
    let old = fs::read_to_string(&f).unwrap();
    fs::write(&f, old.replacen(" - WIP\n", &format!(" - WIP\n\n- **{text}**\n"), 1)).unwrap();
    git(work, &["commit", "-q", "-am", text]);
    git(work, &["push", "-q"]);
}

/// Two products on one main pin the same vendored library, and are released
/// one after the other: the second one's candidate outlives the first's release.
#[test]
fn products_on_one_main_are_released_one_at_a_time() {
    let w = World::new();
    let work = vendored_products(&w);
    let (a, b) = (work.join("products/a"), work.join("products/b"));
    let out = w.train_ok(&a, &["--yes", "train", "--rc"]);
    assert!(out.contains("Release candidates: up v0.1.0-pre, a a-v0.1.0-pre. Only pinned: b."), "{out}");
    let out = w.train_ok(&b, &["--yes", "train", "--rc"]);
    assert!(out.contains("Release candidates: b b-v0.1.0-pre. Skipped: up ("), "{out}");
    assert_ne!(remote_commit(&work, "a-v0.1.0-pre"), remote_commit(&work, "b-v0.1.0-pre"));
    assert!(w.train_ok(&a, &["--yes", "train", "--rc"]).contains("Release candidates: nothing."));

    let out = w.train_ok(&a, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up v0.1.0, a a-v0.1.0. Only pinned: b."), "{out}");
    let out = w.train_ok(&b, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: b b-v0.1.0."), "{out}");
    assert_eq!(fs::read_to_string(work.join("vendor/lib/TAG")).unwrap(), "v0.1.0\n");
    for t in ["a-v0.1.0", "b-v0.1.0"] {
        assert_eq!(git(&work, &["show", &format!("{}:vendor/lib/TAG", remote_commit(&work, t))]), "v0.1.0");
    }
    assert!(w.train_ok(&b, &["--yes", "train", "--release"]).contains("Released: nothing."));

    // Work on one product says nothing about the other.
    w.train_ok(&a, &["--yes", "train", "--next", "--only", "a"]);
    notes(&work, "products/a", "only a");
    let out = w.train_ok(&a, &["--yes", "train"]);
    assert!(out.contains("Pre-released: a a-v0.1.1-pre.") && !out.contains("Only pinned"), "{out}");
}

/// Released, and then another product re-pins the library they share: that
/// one needs a version too.
#[test]
fn a_shared_library_is_not_changed_under_a_released_product() {
    let w = World::new();
    let work = vendored_products(&w);
    let (a, b) = (work.join("products/a"), work.join("products/b"));
    for dir in [&a, &b] {
        w.train_ok(dir, &["--yes", "train", "--rc"]);
        w.train_ok(dir, &["--yes", "train", "--release"]);
    }
    w.ok(&w.path("up"), &["--yes", "--next"]);
    notes(&w.path("up"), ".", "more");
    w.train_ok(&a, &["--yes", "train", "--next"]);
    notes(&work, "products/a", "up 0.1.1");
    let err = w.train_fails(&b, &["--yes", "train"]);
    assert!(err.contains("b: up 0.1.1 is in this train, but b has no version") && !err.contains("  a: "), "{err}");
    // Started in `a`, `b` gets the pin: there is always a branch for it here.
    let out = w.train_ok(&a, &["--yes", "train"]);
    assert!(out.contains("Pre-released: up v0.1.1-pre, a a-v0.1.1-pre. Only pinned: b."), "{out}");
    let err = w.train_fails(&b, &["--yes", "train"]);
    assert!(err.contains("b: its pin lib went from v0.1.0 to v0.1.1-pre, but b has no version"), "{err}");
}

/// up <- mid <- a, b and up <- side, like the Calc-U train, each with a
/// candidate to make and a local build. Their directories in that order.
fn branched_train(w: &World) -> [PathBuf; 5] {
    let own = |name: &str| format!("tag_prefix: {name}-\nlocal_build: ['echo build-{name}']\n");
    let pinning = |name: &str, up: &str| {
        let yaml = by_commit(&pinned_yaml(name, &w.path(&format!("{up}-origin.git")), &format!("{up}-"))) + &own(name);
        w.project(name, &yaml, &[("deps.txt", &format!("up={up}-v0.0.9\ncommit=0\n"))])
    };
    let old = |work: &Path, name: &str| {
        let tag = format!("{name}-v0.0.9");
        git(work, &["tag", &tag, "main"]);
        git(work, &["push", "-q", "origin", &tag]);
    };
    let yaml = "name: up\nversion: { preset: cargo }\nchangelog: { wip_marker: WIP }\nnext: { bump: patch }\n";
    let up = w.project("up", &(yaml.to_string() + &own("up")), &[]);
    old(&up, "up");
    let mid = pinning("mid", "up");
    old(&mid, "mid");
    let dirs = [up, mid, pinning("side", "up"), pinning("a", "mid"), pinning("b", "mid")];
    let list: String = ["up", "mid", "side", "a", "b"].iter().map(|n| format!("  - {{ name: {n}, path: {n} }}\n")).collect();
    fs::write(w.path("release-train.yaml"), format!("groups:\n  ends: [a, b]\nmembers:\n{list}")).unwrap();
    dirs
}

/// The tag `dir` pins.
fn pin_of(dir: &Path) -> String {
    let deps = fs::read_to_string(dir.join("deps.txt")).unwrap();
    deps.lines().next().unwrap().strip_prefix("up=").unwrap().to_string()
}

/// Where it starts decides what is worked on, what is only pinned, and what is
/// left alone.
#[test]
fn the_train_runs_up_to_where_it_is_started() {
    let w = World::new();
    let dirs = branched_train(&w);
    let names = ["up", "mid", "side", "a", "b"];
    for (dir, work, pins) in [
        (0, &["up"][..], "mid, side"),
        (1, &["up", "mid"], "side, a, b"),
        (2, &["up", "side"], "mid"),
        (3, &["up", "mid", "a"], "side, b"),
        (4, &["up", "mid", "b"], "side, a"),
    ] {
        let reach = format!("Started in {}: works on {}", names[dir], work.join(", "));
        for mode in [&["--dry-run", "train"][..], &["--dry-run", "train", "--rc"]] {
            let out = w.train_ok(&dirs[dir], mode);
            assert!(out.contains(&format!("{reach}; only pins {pins}\n")), "{out}");
            for n in names {
                let (builds, pinned) = (work.contains(&n), pins.split(", ").any(|p| p == n));
                assert_eq!(out.lines().any(|l| l.starts_with(&format!("  {n}: ")) && l.contains(&format!("{n}-v0.1.0-pre"))), builds, "{n}: {out}");
                assert_eq!(out.lines().any(|l| l.starts_with(&format!("  {n}: ")) && l.contains("(pin only)")), pinned, "{n}: {out}");
                assert_eq!(out.contains(&format!("  {n}: ")), builds || pinned, "{n}: {out}");
            }
        }
        let out = w.train_ok(&dirs[dir], &["--dry-run", "train", "--local"]);
        assert!(out.contains(&format!("{reach}\n")), "{out}");
        let built: Vec<&str> = names.into_iter().filter(|n| out.contains(&format!("echo build-{n}"))).collect();
        assert_eq!(built, work);
    }

    // For real, from below mid's directory: side has its pin before mid is built.
    let below = dirs[1].join("src/deeper");
    fs::create_dir_all(&below).unwrap();
    let out = w.train_ok(w.tmp.path(), &["--yes", "-C", below.to_str().unwrap(), "train", "--rc"]);
    assert!(out.contains("Release candidates: up up-v0.1.0-pre, mid mid-v0.1.0-pre. Only pinned: side, a, b."), "{out}");
    assert!(out.find("=== side ===").unwrap() < out.find("=== mid ===").unwrap(), "{out}");
    let out = w.train_ok(&dirs[1], &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, mid mid-v0.1.0. Only pinned: side, a, b."), "{out}");
    assert_eq!(dirs[1..].iter().map(|d| pin_of(d)).collect::<Vec<_>>(), ["up-v0.1.0", "up-v0.1.0", "mid-v0.1.0", "mid-v0.1.0"]);
    for (dir, n) in dirs[2..].iter().zip(&names[2..]) {
        assert!(!git(dir, &["ls-remote", "--tags", "origin"]).contains(&format!("{n}-v0.1.0")));
    }

    // The next versions: up's alone, then mid's.
    let manifest = |i: usize| fs::read_to_string(dirs[i].join("Cargo.toml")).unwrap().contains("0.1.1");
    assert!(w.train_ok(&dirs[0], &["--yes", "train", "--next"]).contains("Next version: up\n"));
    assert!(manifest(0) && !manifest(1));
    assert!(w.train_ok(&dirs[3], &["--yes", "train", "--next"]).contains("Next version: mid\n"));
    assert!(manifest(1) && !manifest(2) && !manifest(3));
}

/// `up` is released by hand: the pins are what is left of its train. A
/// released `side` has no branch to take one.
#[test]
fn a_product_released_by_hand_is_still_pinned() {
    for next in [false, true] {
        let w = World::new();
        let [up, mid, side, a, _] = branched_train(&w);
        w.ok(&up, &["--yes", "--rc"]);
        w.ok(&up, &["--yes", "--release"]);
        if next {
            w.ok(&up, &["--yes", "--next"]);
        }
        let out = w.train_ok(&up, &["--yes", "train", "--release"]);
        assert!(out.contains("Released: nothing. Only pinned: mid, side."), "{out}");
        assert_eq!((pin_of(&mid), pin_of(&side), pin_of(&a)), ("up-v0.1.0".into(), "up-v0.1.0".into(), "mid-v0.0.9".into()));
    }

    let w = World::new();
    let [up, mid, side, a, _] = branched_train(&w);
    w.ok(&up, &["--yes", "--rc"]);
    w.ok(&up, &["--yes", "--release"]);
    let out = w.train_ok(&mid, &["--yes", "train"]);
    assert!(out.contains("Pre-released: mid mid-v0.1.0-pre. Only pinned: side, a, b."), "{out}");
    assert_eq!((pin_of(&mid), pin_of(&side), pin_of(&a)), ("up-v0.1.0".into(), "up-v0.1.0".into(), "mid-v0.1.0-pre".into()));

    w.ok(&side, &["--yes", "--rc"]);
    w.ok(&side, &["--yes", "--release"]);
    w.ok(&up, &["--yes", "--next"]);
    notes(&up, ".", "more");
    let err = w.train_fails(&up, &["--yes", "train"]);
    assert!(err.contains("nothing was changed") && err.contains("side: 0.1.0 is released; start its next version before pinning it"), "{err}");
    assert!(!has_tag(&up, "up-v0.1.1-pre") && pin_of(&mid) == "up-v0.1.0");
}

#[test]
fn the_options_choose_among_what_the_train_reaches() {
    let w = World::new();
    let [up, mid, ..] = branched_train(&w);
    for option in ["--only", "--from", "--pin-only"] {
        let err = w.train_fails(&up, &["--dry-run", "train", option, "a"]);
        assert!(err.contains("a train started in up does not reach a"), "{err}");
    }
    assert!(w.train_fails(&up, &["--dry-run", "train", "--only", "ends"]).contains("does not reach ends"));
    let out = w.train_ok(&up, &["--dry-run", "train", "--skip", "side", "a"]);
    assert!(out.contains("works on up; only pins mid\n"), "{out}");
    let out = w.train_ok(&mid, &["--dry-run", "train", "--only", "up", "ends"]);
    assert!(out.contains("works on up; only pins a, b\n"), "{out}");
}

/// The full train, the same from everywhere; only `status` starts outside a
/// product.
#[test]
fn status_is_always_the_full_train() {
    let w = World::new();
    let dirs = branched_train(&w);
    let expected = w.train_ok(&w.path(""), &["train", "status"]);
    assert!(expected.contains("Train ok") && ["up", "mid", "side", "a", "b"].iter().all(|n| expected.contains(&format!("\n{n} 0.1.0  ("))), "{expected}");
    for dir in &dirs {
        assert_eq!(w.train_ok(dir, &["train", "status"]), expected);
    }
}

#[test]
fn the_train_starts_in_one_of_its_products_only() {
    let w = World::new();
    let work = vendored_products(&w);
    let site = w.site();
    let train = "members:\n  - { name: a, path: products/a }\n  - { name: site, path: ../site, release: false }\n";
    let file = work.join("release-train.yaml");
    fs::write(&file, train).unwrap();
    let f = file.to_str().unwrap();
    for mode in [&["train"][..], &["train", "--next"], &["train", "--local"]] {
        // The repository's top, a product that is not listed, a member without releases.
        for dir in [&work, &work.join("products/b"), &site] {
            let err = w.fails(dir, &[mode, &["-f", f]].concat());
            assert!(err.contains("is in no product of the train") && err.contains("/mono/products/a"), "{err}");
        }
        assert!(w.fails(&work, mode).contains("is in no product of the train"));
    }
    let out = w.release(&work.join("products/b"), &["train", "status"]);
    assert!(!String::from_utf8(out.stderr).unwrap().contains("is in no product"));
    // The setting of 0.7.0.
    fs::write(&file, format!("pin_only: [a]\n{train}")).unwrap();
    assert!(w.fails(&work, &["train", "status"]).contains("pin_only"));
}

/// `two_projects` with local steps that log to `../log` (outside both
/// checkouts), committed and pushed.
fn two_local_projects(w: &World) -> (PathBuf, PathBuf) {
    let (up, down) = two_projects(w);
    let mut up_yaml = fs::read_to_string(up.join("release.yaml")).unwrap();
    up_yaml.push_str("local_build: ['echo built-up >> ../log']\n");
    fs::write(up.join("release.yaml"), up_yaml).unwrap();
    let mut down_yaml = pinned_yaml("Down", &w.path("up-origin.git"), "up-");
    down_yaml.push_str("    local: echo pin {path} >> ../log\nlocal_build: ['echo built-down >> ../log']\n");
    fs::write(down.join("release.yaml"), down_yaml).unwrap();
    for dir in [&up, &down] {
        git(dir, &["commit", "-q", "-am", "local steps"]);
        git(dir, &["push", "-q"]);
    }
    fs::write(
        w.path("release-train.yaml"),
        "members:\n  - { name: down, path: down }\n  - { name: up, path: up }\n",
    )
    .unwrap();
    (up, down)
}

#[test]
fn local_builds_upstreams_first_with_their_paths() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    let dry = w.train_ok(&down, &["--dry-run", "train", "--local"]);
    assert!(dry.contains("[dry-run] nothing was built") && !w.path("log").exists(), "{dry}");
    // Dirty trees are built as they are.
    fs::write(up.join("wip.txt"), "x").unwrap();
    let out = w.train_ok(&down, &["train", "--local"]);
    let up_root = fs::canonicalize(&up).unwrap();
    assert_eq!(
        fs::read_to_string(w.path("log")).unwrap(),
        format!("built-up\npin {}\nbuilt-down\n", up_root.display())
    );
    assert!(out.contains("Built locally:") && out.contains("dirty") && out.contains("clean"), "{out}");
    // Only `down`: the upstream's checkout is used, not built.
    fs::remove_file(w.path("log")).unwrap();
    w.train_ok(&down, &["train", "--local", "--only", "down"]);
    assert_eq!(fs::read_to_string(w.path("log")).unwrap(), format!("pin {}\nbuilt-down\n", up_root.display()));
}

/// A local build never looks at the pin, whatever it names.
#[test]
fn a_pin_by_build_is_no_matter_for_a_local_build() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    to_builds(&down);
    let deps = fs::read_to_string(down.join("deps.txt")).unwrap();
    w.train_ok(&down, &["train", "--local"]);
    let up_root = fs::canonicalize(&up).unwrap();
    assert_eq!(fs::read_to_string(w.path("log")).unwrap(), format!("built-up\npin {}\nbuilt-down\n", up_root.display()));
    assert_eq!(fs::read_to_string(down.join("deps.txt")).unwrap(), deps);
}

/// `release --local`: one project, against its upstreams' checkouts, found
/// through the train file; the upstreams are not built.
#[test]
fn one_project_is_built_locally() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    assert!(w.fails(&down, &["--local"]).contains("Give it with -f FILE"));
    let yaml = fs::read_to_string(down.join("release.yaml")).unwrap();
    fs::write(down.join("release.yaml"), format!("{yaml}train: ../release-train.yaml\n")).unwrap();
    let up_root = fs::canonicalize(&up).unwrap();
    let dry = w.ok(&down, &["--dry-run", "--local"]);
    assert!(dry.contains("[dry-run] in") && !w.path("log").exists(), "{dry}");
    let out = w.ok(&down, &["--local"]);
    assert_eq!(fs::read_to_string(w.path("log")).unwrap(), format!("pin {}\nbuilt-down\n", up_root.display()));
    assert!(out.contains(&git(&up, &["rev-parse", "--short=7", "HEAD"])) && out.contains("clean"), "{out}");
    assert!(w.fails(&down, &["--local", "--check"]).contains("uncommitted changes: release.yaml"));
    // Without a pin to take from a checkout no train file is needed.
    w.ok(&up, &["--local", "--strict"]);
    fs::write(up.join("release.yaml"), "name: Up\nversion: { preset: cargo }\n").unwrap();
    assert!(w.fails(&up, &["--local"]).contains("no `local_build`"));
    assert!(w.fails(&up, &["--check"]).contains("go with --local"));
}

/// A local train builds whatever the members' state, and says for whom a
/// pre-release train would stop.
#[test]
fn a_local_train_needs_no_versions() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    git(&up, &["tag", "up-v0.0.10", "main"]);
    git(&up, &["push", "-q", "origin", "up-v0.0.10"]);
    let cl = w.path("down").join("CHANGELOG.md");
    fs::write(&cl, "# Changelog\n\n## [0.1.0] - WIP\n").unwrap();
    let out = w.train_ok(&down, &["train", "--local"]);
    assert!(out.contains("A pre-release train would stop: down has no version to take what is new"), "{out}");
}

#[test]
fn local_check_and_strict_and_the_trains_pre_flight() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    w.train_ok(&down, &["train", "--local", "--strict"]);

    // Dirty: --check refuses before building anything, and so does `run`.
    fs::write(up.join("README.md"), "changed\n").unwrap();
    let err = w.train_fails(&down, &["train", "--local", "--check"]);
    assert!(err.contains("not clean") && err.contains("up: uncommitted changes: README.md"), "{err}");
    git(&up, &["checkout", "README.md"]);
    fs::write(up.join("wip.txt"), "x").unwrap();
    let err = w.train_fails(&down, &["train", "--local", "--check"]);
    assert!(err.contains("up: uncommitted changes: wip.txt"), "{err}");
    let err = w.train_fails(&down, &["--yes", "train"]);
    assert!(err.contains("the train does not start") && err.contains("up: uncommitted changes"), "{err}");
    assert!(!git(&up, &["ls-remote", "--tags", "origin"]).contains("up-v0.1.0"));
    // Leaving the dirty member out lets the rest through.
    w.train_ok(&down, &["train", "--local", "--check", "--skip", "up"]);
    fs::remove_file(up.join("wip.txt")).unwrap();

    // Committed, not pushed: --check passes, --strict refuses.
    fs::write(down.join("more.txt"), "x").unwrap();
    git(&down, &["add", "more.txt"]);
    git(&down, &["commit", "-q", "-m", "more"]);
    w.train_ok(&down, &["train", "--local", "--check"]);
    let err = w.train_fails(&down, &["train", "--local", "--strict"]);
    assert!(err.contains("down: 1 unpushed commit(s) on 'dev-0.1.0'"), "{err}");
    assert!(w.train_fails(&down, &["--dry-run", "train"]).contains("the train does not start"));
    git(&down, &["push", "-q"]);
    w.train_ok(&down, &["train", "--local", "--strict"]);

    // Behind its upstream.
    git(&down, &["reset", "-q", "--hard", "HEAD~1"]);
    let err = w.train_fails(&down, &["train", "--local", "--strict"]);
    assert!(err.contains("down: 'dev-0.1.0' is 1 commit(s) behind 'origin/dev-0.1.0'"), "{err}");
}

/// Change the `release.yaml` of the project at `dir`, and push it.
fn change_yaml(dir: &Path, subject: &str, change: impl Fn(&str) -> String) {
    let file = dir.join("release.yaml");
    fs::write(&file, change(&fs::read_to_string(&file).unwrap())).unwrap();
    git(dir, &["commit", "-q", "-am", subject]);
    git(dir, &["push", "-q"]);
    simplified(dir);
}

/// `two_projects` whose pin also records the commit (`read.commit`), with a
/// train file listing both.
fn pre_train(w: &World) -> (PathBuf, PathBuf) {
    let (up, down) = two_projects(w);
    change_yaml(&down, "pin by commit", by_commit);
    let train = "members:\n  - { name: up, path: up }\n  - { name: down, path: down }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    (up, down)
}

fn remote_commit(work: &Path, tag: &str) -> String {
    let out = git(work, &["ls-remote", "origin", &format!("refs/tags/{tag}")]);
    out.split('\t').next().unwrap().to_string()
}

/// `release train`: plain pre-releases only, the downstream pinned to the upstream's
/// `-pre` at its commit; run again, nothing is cut twice.
#[test]
fn a_pre_train_pins_downstreams_to_pre_tags() {
    let w = World::new();
    let (up, down) = pre_train(&w);

    let dry = w.train_ok(&down, &["--dry-run", "train"]);
    assert!(dry.contains("up: pre-release up-v0.1.0-pre"), "{dry}");
    assert!(dry.contains("down: pin up to up-v0.1.0-pre; pre-release v0.1.0-pre"), "{dry}");

    let out = w.train_ok(&down, &["--yes", "train"]);
    assert!(out.contains("Pre-released: up up-v0.1.0-pre, down v0.1.0-pre."), "{out}");
    let up_tags = git(&up, &["ls-remote", "--tags", "origin"]);
    assert!(up_tags.contains("refs/tags/up-v0.1.0-pre"), "{up_tags}");
    assert!(!up_tags.lines().any(|l| l.ends_with("refs/tags/up-v0.1.0")), "{up_tags}");
    let commit = remote_commit(&up, "up-v0.1.0-pre");
    assert_eq!(
        fs::read_to_string(down.join("deps.txt")).unwrap(),
        format!("up=up-v0.1.0-pre\ncommit={commit}\n")
    );
    let down_tags = git(&down, &["ls-remote", "--tags", "origin"]);
    assert!(down_tags.contains("refs/tags/v0.1.0-pre"), "{down_tags}");
    assert!(!down_tags.lines().any(|l| l.ends_with("refs/tags/v0.1.0")), "{down_tags}");
    assert_eq!(remote_commit(&down, "v0.1.0-pre"), git(&down, &["rev-parse", "HEAD"]));

    let again = w.train_ok(&down, &["--yes", "train"]);
    assert!(
        again.contains("up: nothing to do (pre-release up-v0.1.0-pre is current)")
            && again.contains("down: nothing to do (pre-release v0.1.0-pre is current)"),
        "{again}"
    );
    // --rc stays refused while the pin is a pre-release.
    assert!(w.fails(&down, &["--yes", "--rc"]).contains("pin up is the pre-release up-v0.1.0-pre"));
}

/// A re-cut `-pre` moves its tag: the pin, same tag name, is MOVED and the
/// next pre train re-pins it at the new commit.
#[test]
fn a_moved_pre_tag_is_repinned() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    w.train_ok(&down, &["--yes", "train"]);

    fs::write(up.join("more.txt"), "more\n").unwrap();
    git(&up, &["add", "."]);
    git(&up, &["commit", "-q", "-m", "more"]);
    git(&up, &["push", "-q"]);
    w.ok(&up, &["--yes"]);
    let commit = remote_commit(&up, "up-v0.1.0-pre");
    assert_eq!(commit, git(&up, &["rev-parse", "HEAD"]));

    let pins = w.ok(&down, &["pins"]);
    assert!(pins.contains("PRE MOVED"), "{pins}");

    let out = w.train_ok(&down, &["--yes", "train", "--from", "down"]);
    assert!(out.contains("down: pin up to up-v0.1.0-pre; pre-release v0.1.0-pre"), "{out}");
    assert_eq!(
        fs::read_to_string(down.join("deps.txt")).unwrap(),
        format!("up=up-v0.1.0-pre\ncommit={commit}\n")
    );
    assert_eq!(remote_commit(&down, "v0.1.0-pre"), git(&down, &["rev-parse", "HEAD"]));
    assert!(!w.ok(&down, &["pins"]).contains("MOVED"));
    assert!(w.ok(&down, &["pin", "up", "up-v0.1.0-pre"]).contains("already pinned to up-v0.1.0-pre"));
}

/// Started past an upstream that is not released, a release train refuses; a
/// pin to a `-pre` without its commit is refused before anything starts.
#[test]
fn a_train_does_not_start_on_the_wrong_pins() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    let err = w.train_fails(&down, &["--yes", "train", "--release", "--from", "down"]);
    assert!(err.contains("down: pin up is on up-v0.1.0-pre: up 0.1.0 is not released; release it in this train"), "{err}");

    let yaml = fs::read_to_string(down.join("release.yaml")).unwrap().replace(", commit: '(?m)^commit=(\\S+)'", "");
    fs::write(down.join("release.yaml"), yaml).unwrap();
    git(&down, &["commit", "-q", "-am", "no commit"]);
    git(&down, &["push", "-q"]);
    let head = remote_commit(&up, "up-v0.1.0-pre");
    let err = w.train_fails(&down, &["--yes", "train"]);
    assert!(err.contains("without its commit: add `commit` to its `read`"), "{err}");
    assert_eq!(remote_commit(&up, "up-v0.1.0-pre"), head);
}

fn commit(work: &Path, file: &str) {
    fs::write(work.join(file), "x\n").unwrap();
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", file]);
}

/// `release status` through a version's life; it changes nothing.
#[test]
fn status_of_one_product() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    // No train file reaches it: the upstream is known by its releases.
    w.releases("me/up", &[("up-v0.0.9", false)]);
    let out = w.ok(&down, &["status"]);
    assert!(out.contains("Down 0.1.0  ("), "{out}");
    assert!(out.contains("git        clean, pushed") && out.contains("no pre-release yet (no release yet)"), "{out}");
    assert!(out.contains("(me/up, by its GitHub releases)") && out.contains("next       ok: 0.1.0 is in progress on 'dev-0.1.0'"), "{out}");

    // With it, by its checkout.
    let yaml = fs::read_to_string(down.join("release.yaml")).unwrap() + "train: ../release-train.yaml\n";
    fs::write(down.join("release.yaml"), yaml).unwrap();
    git(&down, &["commit", "-q", "-am", "train"]);
    git(&down, &["push", "-q"]);
    let out = w.ok(&down, &["status"]);
    assert!(out.contains("waits for up: pre-release it first") && !out.contains("\nup "), "{out}");

    w.train_ok(&down, &["--yes", "train"]);
    let out = w.ok(&down, &["status"]);
    assert!(out.contains("pre-release v0.1.0-pre is current"), "{out}");
    assert!(out.contains("can be pre-released on its own; its release waits for up 0.1.0"), "{out}");

    // Uncommitted, unpushed, behind: each is named, and nothing is touched.
    let state = |d: &Path| (git(d, &["rev-parse", "HEAD"]), git(d, &["status", "--porcelain"]), git(d, &["ls-remote", "origin"]));
    fs::write(up.join("new.txt"), "x").unwrap();
    let before = state(&up);
    let _ = fs::remove_file(w.gh.state.join("log"));
    let out = String::from_utf8(w.release(&up, &["status"]).stdout).unwrap();
    assert!(out.contains("uncommitted changes: new.txt") && out.contains("not in sync: 1 file not committed"), "{out}");
    assert_eq!(state(&up), before);
    let log = fs::read_to_string(w.gh.state.join("log")).unwrap();
    assert!(log.lines().all(|l| l.starts_with("auth status") || l.starts_with("release view") || l.starts_with("release list")), "{log}");
    commit(&up, "more.txt");
    let out = w.release(&up, &["status"]);
    assert_eq!(out.status.code(), Some(1));
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.contains("1 unpushed commit(s)") && out.contains("2 files changed since up-v0.1.0-pre"), "{out}");
    git(&up, &["push", "-q"]);
    w.ok(&up, &["status"]);
    git(&up, &["reset", "-q", "--hard", "HEAD~1"]);
    let out = String::from_utf8(w.release(&up, &["status"]).stdout).unwrap();
    assert!(out.contains("1 commit(s) behind") && out.contains("changed on origin, not pulled"), "{out}");
    git(&up, &["pull", "-q"]);

    // It is a word, not an option.
    assert!(w.fails(&up, &["--rc", "status"]).contains("takes no mode option"));
    assert!(w.fails(&up, &["statsu"]).contains("unrecognized subcommand"));
    fs::write(w.gh.state.join("no-login"), "").unwrap();
    assert!(w.fails(&up, &["status"]).contains("not logged in"));
}

/// Released is fine, until something changes before `--next`.
#[test]
fn status_of_a_released_train() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    let base = w.path("");
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    let out = w.ok(&base, &["train", "status"]);
    assert!(out.contains("all are release candidates"), "{out}");
    w.train_ok(&down, &["--yes", "train", "--release"]);
    let out = w.ok(&base, &["train", "status"]);
    assert!(out.contains("Train ok: nothing to pre-release.\nFully released."), "{out}");
    assert!(out.contains("ok: 0.1.0 is released, its next version is not started"), "{out}");

    commit(&up, "late.txt");
    git(&up, &["push", "-q"]);
    let out = w.release(&base, &["train", "status"]);
    assert_eq!(out.status.code(), Some(1));
    let out = String::from_utf8(out.stdout).unwrap();
    assert!(out.contains("NOT OK: 0.1.0 is released, but 1 file changed since on 'dev-0.1.0': release --next"), "{out}");
    assert!(out.contains("Train NOT OK: `release train` would not start:") && out.contains("\ndown 0.1.0"), "{out}");
    // One product's own --next, outside the train; it brings late.txt over.
    w.ok(&up, &["--yes", "--next"]);
    let out = w.ok(&up, &["status"]);
    assert!(out.contains("no release notes yet, but 1 commit(s) (last release up-v0.1.0)") && out.contains("ok: 0.1.1 is in progress on 'dev-0.1.1'"), "{out}");
    w.ok(&base, &["train", "status"]);

    assert!(w.fails(&base, &["train", "--from", "up", "status"]).contains("shows the whole train"));
    fs::write(down.join("release.yaml"), "name: [\n").unwrap();
    assert!(w.fails(&base, &["train", "status"]).contains("member down"));
}

/// Files of another product in the repository do not concern this one.
#[test]
fn status_in_a_repository_with_several_products() {
    let w = World::new();
    let work = vendored_products(&w);
    let of = |p: &str| {
        let out = w.release(&work, &["-C", &format!("products/{p}"), "status"]);
        String::from_utf8(out.stdout).unwrap()
    };
    fs::write(work.join("products/b/new.txt"), "x").unwrap();
    let (a, b) = (of("a"), of("b"));
    assert!(a.contains("uncommitted changes") && !a.contains("not in sync"), "{a}");
    assert!(b.contains("uncommitted changes") && b.contains("not in sync: 1 file not committed"), "{b}");
}

/// The asset every release has from now on, as GitHub and the pins' `update`
/// (../asset) give it.
fn asset(w: &World, sha256: &str) {
    fs::write(w.path("asset"), sha256).unwrap();
    fs::write(w.gh.state.join("digest"), sha256).unwrap();
}

/// Change the project at `dir` to pins `by: build`.
fn to_builds(dir: &Path) {
    change_yaml(dir, "pin by build", |yaml| {
        let new = by_build(yaml);
        assert!(new.contains("by: build") && new.contains("assets:") && new.contains("{from}"), "{new}");
        new
    });
}

fn build_train(w: &World) -> (PathBuf, PathBuf) {
    asset(w, "aa11");
    let (up, down) = pre_train(w);
    to_builds(&down);
    (up, down)
}

fn push_commit(dir: &Path, file: &str) {
    commit(dir, file);
    git(dir, &["push", "-q"]);
    simplified(dir);
}

/// How often `tag` was built: each build ends with recording its commit.
fn builds_of(w: &World, tag: &str) -> usize {
    let is_build = |l: &&str| l.starts_with(&format!("release edit {tag} --notes-file"));
    w.gh.log().lines().filter(is_build).count()
}

/// The candidate's pin is the release's: `--release` re-pins and builds nothing.
#[test]
fn a_pin_by_build_outlives_the_promotion() {
    let w = World::new();
    let (up, down) = build_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    let built = remote_commit(&up, "up-v0.1.0-pre");
    let deps = format!("up=up-v0.1.0\ncommit={built}\nasset=aa11\nfrom=up-v0.1.0-pre\n");
    assert_eq!(fs::read_to_string(down.join("deps.txt")).unwrap(), deps);
    let head = git(&down, &["rev-parse", "HEAD"]);
    assert_eq!(remote_commit(&down, "v0.1.0-pre"), head);
    assert!(w.train_ok(&down, &["--yes", "train", "--rc"]).contains("Release candidates: nothing."));
    let pins = w.ok(&down, &["pins"]);
    assert!(pins.contains("up-v0.1.0-pre") && pins.contains("PRE") && !pins.contains("MOVED"), "{pins}");
    assert!(w.ok(&down, &["pin", "up", "up-v0.1.0-pre"]).contains("already pinned to up-v0.1.0-pre"));
    // By hand: not before the upstream is released.
    assert!(w.fails(&down, &["--yes", "--release"]).contains("pin up is the pre-release up-v0.1.0-pre: release that first"));
    let err = w.train_fails(&down, &["--yes", "train", "--release", "--from", "down"]);
    assert!(err.contains("up 0.1.0 is not released; release it in this train"), "{err}");

    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, down v0.1.0."), "{out}");
    assert!(!out.contains("pin up to") && !out.contains("again; release"), "{out}");
    assert_ne!(remote_commit(&up, "up-v0.1.0"), built, "the release is a squash commit");
    assert_eq!(git(&down, &["rev-parse", "HEAD"]), head);
    assert_eq!((builds_of(&w, "up-v0.1.0-pre"), builds_of(&w, "v0.1.0-pre")), (1, 1));
    assert_eq!(git(&down, &["show", "main:deps.txt"]), deps.trim());
    assert!(!w.ok(&down, &["pins"]).contains("MOVED"));
    let again = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(again.contains("Released: nothing. Skipped: up (released, nothing new), down (released, nothing new)."), "{again}");
}

/// Released by hand, one after the other: the same.
#[test]
fn a_pin_by_build_is_right_after_a_release_by_hand() {
    let w = World::new();
    let (up, down) = build_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    let head = git(&down, &["rev-parse", "HEAD"]);
    w.ok(&up, &["--yes", "--release"]);
    w.ok(&down, &["--yes", "--release"]);
    assert!(has_tag(&down, "v0.1.0"));
    assert_eq!((git(&down, &["rev-parse", "HEAD"]), builds_of(&w, "v0.1.0-pre")), (head, 1));
}

/// The upstream's candidate is cut again after the downstream's: that one is
/// re-pinned and built again, also when the upstream is released already.
#[test]
fn a_pin_by_build_to_a_re_cut_candidate_is_re_pinned() {
    for released in [false, true] {
        let w = World::new();
        let (up, down) = build_train(&w);
        w.train_ok(&down, &["--yes", "train", "--rc"]);
        push_commit(&up, "more.txt");
        w.ok(&up, &["--yes", "--rc"]);
        assert!(w.ok(&down, &["pins"]).contains("PRE MOVED"));
        if released {
            w.ok(&up, &["--yes", "--release"]);
            assert!(w.ok(&down, &["pins"]).contains("MOVED"));
        }
        assert!(w.fails(&down, &["--yes", "--release"]).contains("pin up names another build than up-v0.1.0"));
        let out = w.train_ok(&down, &["--yes", "train", "--release"]);
        assert!(out.contains("down: pin up to up-v0.1.0; build the candidate again; release v0.1.0"), "{out}");
        assert_eq!(builds_of(&w, "v0.1.0-pre"), 2);
        let commit = remote_commit(&up, "up-v0.1.0");
        assert!(git(&down, &["show", "main:deps.txt"]).contains(&format!("commit={commit}")));
    }
}

/// An asset that was replaced makes it another build, at the same commit; an
/// update that does not take the new one is refused.
#[test]
fn a_replaced_asset_is_another_build() {
    let w = World::new();
    let (_, down) = build_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    fs::write(w.gh.state.join("digest"), "bb22").unwrap();
    assert!(w.ok(&down, &["pins"]).contains("MOVED"));
    assert!(w.fails(&down, &["pin", "up", "up-v0.1.0-pre"]).contains("do not give the build of up-v0.1.0-pre"));
    asset(&w, "bb22");
    w.ok(&down, &["pin", "up", "up-v0.1.0-pre"]);
    assert!(!w.ok(&down, &["pins"]).contains("MOVED"));
}

/// A build that is not finished cannot be pinned; neither can a tag without a
/// release.
#[test]
fn a_pin_by_build_wants_a_finished_release() {
    let w = World::new();
    let (up, down) = build_train(&w);
    w.ok(&up, &["--yes"]);
    fs::write(w.gh.state.join("up-v0.1.0-pre.body"), "notes\n").unwrap();
    let err = w.fails(&down, &["pin", "up", "up-v0.1.0-pre"]);
    assert!(err.contains("the build of up-v0.1.0-pre in me/up is not finished"), "{err}");
    assert!(w.fails(&down, &["pin", "up", "up-v0.0.9"]).contains("me/up has no release up-v0.0.9"));
}

/// A release without the built commit (an older ReleaseIt's): its tag's commit
/// counts, so the downstream is re-pinned once.
#[test]
fn a_release_without_its_built_commit_goes_by_its_tag() {
    let w = World::new();
    let (up, down) = build_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    w.ok(&up, &["--yes", "--release"]);
    fs::write(w.gh.state.join("up-v0.1.0.body"), "notes\n").unwrap();
    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("down: pin up to up-v0.1.0; build the candidate again"), "{out}");
    assert!(git(&down, &["show", "main:deps.txt"]).contains(&format!("commit={}", remote_commit(&up, "up-v0.1.0"))));
}

/// The upstream's promotion stops halfway; the same command finishes it, and
/// the downstream still needs no build.
#[test]
fn an_interrupted_promotion_keeps_the_pins_by_build() {
    let w = World::new();
    let (up, down) = build_train(&w);
    w.train_ok(&down, &["--yes", "train", "--rc"]);
    let head = git(&down, &["rev-parse", "HEAD"]);
    fs::write(w.gh.state.join("fail-edit"), "").unwrap();
    w.train_fails(&down, &["--yes", "train", "--release"]);
    assert!(has_tag(&up, "up-v0.1.0"));
    fs::remove_file(w.gh.state.join("fail-edit")).unwrap();
    assert!(w.ok(&down, &["pins"]).contains("up-v0.1.0-pre"), "its release is still the pre-release");
    let out = w.train_ok(&down, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, down v0.1.0.") && !out.contains("pin up to"), "{out}");
    assert_eq!((git(&down, &["rev-parse", "HEAD"]), builds_of(&w, "v0.1.0-pre")), (head, 1));
}

/// up <- mid <- a, b and up <- side, with `mid` on a pin by tag: it is built
/// again, and so is what is below it; `side`, by build, keeps its pin.
#[test]
fn pins_of_both_kinds_mix() {
    let w = World::new();
    asset(&w, "aa11");
    let [_, mid, side, a, b] = branched_train(&w);
    for dir in [&side, &a, &b] {
        to_builds(dir);
    }
    let pins_of = || [&mid, &side, &a, &b].map(|d| fs::read_to_string(d.join("deps.txt")).unwrap());
    w.train_ok(&a, &["--yes", "train", "--rc"]);
    let rc = pins_of();
    let out = w.train_ok(&a, &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, mid mid-v0.1.0, a a-v0.1.0. Only pinned: b."), "{out}");
    let fin = pins_of();
    assert!(fin[0] != rc[0] && fin[1] == rc[1] && fin[2] != rc[2] && fin[3] != rc[3], "{rc:?} {fin:?}");
    assert_eq!(["up", "mid", "a"].map(|n| builds_of(&w, &format!("{n}-v0.1.0-pre"))), [1, 2, 2]);
}

/// All by build: started at its end, the train only promotes.
#[test]
fn a_whole_train_by_build_is_built_once() {
    let w = World::new();
    asset(&w, "aa11");
    let dirs = branched_train(&w);
    dirs[1..].iter().for_each(|d| to_builds(d));
    let heads = || dirs.each_ref().map(|d| git(d, &["rev-parse", "HEAD"]));
    w.train_ok(&dirs[3], &["--yes", "train", "--rc"]);
    let rc = heads();
    let out = w.train_ok(&dirs[3], &["--yes", "train", "--release"]);
    assert!(out.contains("Released: up up-v0.1.0, mid mid-v0.1.0, a a-v0.1.0.") && !out.contains("Only pinned"), "{out}");
    assert_eq!(heads(), rc);
    assert_eq!(["up", "mid", "a"].map(|n| builds_of(&w, &format!("{n}-v0.1.0-pre"))), [1, 1, 1]);
    // What only got its pin goes on from there, on the released ones.
    let out = w.train_ok(&dirs[4], &["--yes", "train", "--rc"]);
    assert!(out.contains("Release candidates: b b-v0.1.0-pre."), "{out}");
    assert_eq!(heads()[..4], rc[..4]);
}
