//! Pins, their guards, "what was built is what is released", and the train:
//! throwaway repositories with bare origins and a fake `gh`.

mod common;

use common::FakeGh;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const FAKE_GH: &str = r#"#!/bin/bash
# State: $GH_STATE/<tag>.json per release; $GH_STATE/list-<owner>_<repo>.json
# answers `release list -R owner/repo`. Log: $GH_STATE/log.
echo "$*" >> "$GH_STATE/log"
case "$1 $2" in
  "release view")
    f="$GH_STATE/$3.json"; [ -f "$f" ] || { echo "release not found" >&2; exit 1; }
    b=$(grep -o '<!-- releaseit: [^>]*-->' "$GH_STATE/$3.body" 2>/dev/null); sed "s#}\$#,\"body\":\"$b\"}#" "$f" ;;
  "release list")
    f="$GH_STATE/list-$(echo "$4" | tr / _).json"; if [ -f "$f" ]; then cat "$f"; else echo "[]"; fi ;;
  "release create")
    tag="$3"; shift 3; assets=""
    if [ -e "$GH_STATE/fail-$tag" ]; then echo "HTTP 502" >&2; exit 1; fi
    prev=""; for a in "$@"; do [ "$prev" = "--notes-file" ] && cp "$a" "$GH_STATE/$tag.body"; prev="$a"; done
    while [ $# -gt 0 ] && [ "${1#--}" = "$1" ]; do assets="$assets${assets:+,}{\"name\":\"$(basename "$1")\"}"; shift; done
    pre=false; for a in "$@"; do [ "$a" = "--prerelease" ] && pre=true; done
    echo "{\"isPrerelease\":$pre,\"isDraft\":false,\"assets\":[$assets],\"url\":\"https://x/$tag\"}" > "$GH_STATE/$tag.json" ;;
  "release edit")
    tag="$3"; shift 3; new="$tag"; pre=""; notes=""
    if [ -e "$GH_STATE/fail-edit" ]; then echo "HTTP 502" >&2; exit 1; fi
    while [ $# -gt 0 ]; do
      case "$1" in --tag) new="$2"; shift ;; --notes-file) notes="$2"; shift ;; --prerelease=false) pre=false ;; --prerelease) pre=true ;; esac; shift
    done
    j=$(cat "$GH_STATE/$tag.json")
    [ -n "$pre" ] && j=$(echo "$j" | sed -E "s/\"isPrerelease\":(true|false)/\"isPrerelease\":$pre/")
    echo "$j" | sed "s#https://x/$tag#https://x/$new#" > "$GH_STATE/$new.json"
    [ -n "$notes" ] && cp "$notes" "$GH_STATE/$new.body"
    [ "$new" != "$tag" ] && rm "$GH_STATE/$tag.json"; true ;;
  "release upload") ;;
  *) echo "fake gh: unsupported: $*" >&2; exit 2 ;;
esac
"#;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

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

    /// GitHub has the final release of `tag`.
    fn released(&self, tag: &str) {
        let json = format!("{{\"isPrerelease\":false,\"isDraft\":false,\"assets\":[],\"url\":\"https://x/{tag}\"}}");
        fs::write(self.gh.state.join(format!("{tag}.json")), json).unwrap();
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

#[test]
fn the_train_releases_upstreams_first() {
    let w = World::new();
    let (up, down) = two_projects(&w);
    // Listed downstream first: the pins decide the order.
    let train = "members:\n  - { name: down, path: down }\n  - { name: up, path: up }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    let base = w.path("");

    let status = w.ok(&base, &["train", "status"]);
    let (u, d) = (
        status.find("up  (").unwrap(),
        status.find("down  (").unwrap(),
    );
    assert!(u < d, "{status}");
    assert!(
        status.contains("0.1.0: not released") && status.contains("(member up)"),
        "{status}"
    );

    let dry = w.ok(&base, &["--dry-run", "train", "run"]);
    assert!(
        dry.contains("down: pin up to up-v0.1.0; release --rc"),
        "{dry}"
    );

    w.ok(&base, &["--yes", "train", "run"]);
    assert!(git(&up, &["ls-remote", "--tags", "origin"]).contains("refs/tags/up-v0.1.0"));
    assert!(
        fs::read_to_string(down.join("deps.txt"))
            .unwrap()
            .starts_with("up=up-v0.1.0\n")
    );
    assert!(git(&down, &["ls-remote", "--tags", "origin"]).contains("refs/tags/v0.1.0"));
    // --yes starts no next version: it names the command.
    assert!(git(&up, &["rev-parse", "--abbrev-ref", "HEAD"]) == "dev-0.1.0");
    // Done: run again and nothing is left.
    let again = w.ok(&base, &["--yes", "train", "run"]);
    assert!(
        again.contains("up: nothing to do") && again.contains("down: nothing to do"),
        "{again}"
    );
}

#[test]
fn a_member_without_releases_is_only_told() {
    let w = World::new();
    let (_up, _down) = two_projects(&w);
    let site = w.path("site");
    fs::create_dir_all(&site).unwrap();
    git(&site, &["init", "-q", "-b", "main"]);
    git(&site, &["remote", "add", "origin", w.path("site-origin.git").to_str().unwrap()]);
    fs::write(site.join("pins.txt"), "up=up-v0.0.9\n").unwrap();
    let train = format!(
        "members:\n  - {{ name: up, path: up }}\n  - name: site\n    path: site\n    release: false\n    pins:\n      \
         - {{ name: up, repo: me/up, tag_prefix: up-, remote: {}, read: {{ file: pins.txt, regex: '^up=(\\S+)' }}, \
         update: 'echo up={{tag}} > pins.txt', files: [pins.txt] }}\n",
        w.path("up-origin.git").display()
    );
    fs::write(w.path("release-train.yaml"), train).unwrap();
    let out = w.ok(&w.path(""), &["--yes", "train", "run"]);
    assert!(out.contains("site: not changed by the train") && out.contains("echo up=up-v0.1.0 > pins.txt"), "{out}");
    assert_eq!(fs::read_to_string(site.join("pins.txt")).unwrap(), "up=up-v0.0.9\n");
}

#[test]
fn pin_only_members_are_pinned_not_released() {
    let w = World::new();
    let (up, down) = two_projects(&w);
    let train = "groups:\n  downstream: [down]\nmembers:\n  - { name: up, path: up }\n  - { name: down, path: down }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    assert!(w.fails(&w.path(""), &["train", "run", "--pin-only", "dow"]).contains("no member or group `dow`"));
    let out = w.ok(&w.path(""), &["--yes", "train", "run", "--pin-only", "downstream"]);
    assert!(out.contains("down: pin up to up-v0.1.0 (pin only: no release)"), "{out}");
    assert!(git(&up, &["ls-remote", "--tags", "origin"]).contains("refs/tags/up-v0.1.0"));
    assert!(fs::read_to_string(down.join("deps.txt")).unwrap().starts_with("up=up-v0.1.0\n"));
    assert_eq!(git(&down, &["log", "-1", "--format=%s", "origin/dev-0.1.0"]), "Pin up to up-v0.1.0");
    assert!(!git(&down, &["ls-remote", "--tags", "origin"]).contains("refs/tags/v0.1.0"));
    assert!(w.ok(&w.path(""), &["--yes", "train", "run", "--pin-only", "down"]).contains("down: nothing to pin"));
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
                 \x20   read: {{ file: ../../vendor/lib/TAG, regex: '^(\\S+)' }}\n\
                 \x20   update: echo {{tag}} > ../../vendor/lib/TAG\n    files: [../../vendor/lib/]\n",
                up.display()
            ),
        )
        .unwrap();
    }
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "init"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    fs::write(
        w.path("release-train.yaml"),
        "members:\n  - { name: a, path: mono/products/a }\n  - { name: b, path: mono/products/b }\n  - { name: up, path: up }\n",
    )
    .unwrap();
    work
}

/// Two trunk products in one repository pin the same vendored library: the
/// first re-pins it, and the second, already pinned by that, is released too.
#[test]
fn products_sharing_a_vendored_pin_are_both_released() {
    let w = World::new();
    let work = vendored_products(&w);
    // Both released once, before the upstream's new release.
    for p in ["a", "b"] {
        git(&work, &["tag", &format!("{p}-v0.0.1")]);
    }
    git(&work, &["push", "-q", "--tags"]);

    w.ok(&w.path(""), &["--yes", "train", "run"]);
    assert_eq!(fs::read_to_string(work.join("vendor/lib/TAG")).unwrap(), "v0.1.0\n");
    let tags = git(&work, &["ls-remote", "--tags", "origin"]);
    assert!(tags.contains("refs/tags/a-v0.1.0") && tags.contains("refs/tags/b-v0.1.0"), "{tags}");
}

/// Writes release notes into the product's open 0.1.1 entry, commits, pushes.
fn write_notes(work: &Path, p: &str) {
    let f = work.join("products").join(p).join("CHANGELOG.md");
    let text = fs::read_to_string(&f).unwrap();
    let text = text.replacen("## [0.1.1] - WIP\n", "## [0.1.1] - WIP\n\n- **Fix** what lib fixed\n", 1);
    fs::write(&f, text).unwrap();
    git(work, &["commit", "-q", "-am", &format!("{p}: notes")]);
    git(work, &["push", "-q"]);
}

/// Both products already released: the second one's pin was changed by the
/// first one's re-pin, and it is released all the same. A version opened only
/// for a re-pin has no notes: the train stops for them, and goes on after.
#[test]
fn released_products_sharing_a_vendored_pin_are_both_released() {
    let w = World::new();
    let work = vendored_products(&w);
    for p in ["a", "b"] {
        git(&work, &["tag", &format!("{p}-v0.1.0")]);
        w.released(&format!("{p}-v0.1.0"));
    }
    git(&work, &["push", "-q", "--tags"]);
    let base = w.path("");

    let dry = w.ok(&base, &["--dry-run", "train", "run"]);
    assert!(dry.contains("a: warning: the next version has no release notes yet"), "{dry}");

    let err = w.fails(&base, &["--yes", "train", "run"]);
    assert!(err.contains("a: 0.1.1 has no release notes") && err.contains("--from a"), "{err}");
    assert_eq!(fs::read_to_string(work.join("vendor/lib/TAG")).unwrap(), "v0.1.0\n");
    write_notes(&work, "a");

    let err = w.fails(&base, &["--yes", "train", "run", "--from", "a"]);
    assert!(err.contains("b: 0.1.1 has no release notes"), "{err}");
    write_notes(&work, "b");

    w.ok(&base, &["--yes", "train", "run", "--from", "b"]);
    let tags = git(&work, &["ls-remote", "--tags", "origin"]);
    assert!(tags.contains("refs/tags/a-v0.1.1") && tags.contains("refs/tags/b-v0.1.1"), "{tags}");
    let again = w.ok(&base, &["--yes", "train", "run"]);
    assert!(again.contains("a: nothing to do") && again.contains("b: nothing to do"), "{again}");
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
    let (up, _down) = two_local_projects(&w);
    let dry = w.ok(&w.path(""), &["--dry-run", "train", "local"]);
    assert!(dry.contains("[dry-run] nothing was built") && !w.path("log").exists(), "{dry}");
    // Dirty trees are built as they are.
    fs::write(up.join("wip.txt"), "x").unwrap();
    let out = w.ok(&w.path(""), &["train", "local"]);
    let up_root = fs::canonicalize(&up).unwrap();
    assert_eq!(
        fs::read_to_string(w.path("log")).unwrap(),
        format!("built-up\npin {}\nbuilt-down\n", up_root.display())
    );
    assert!(out.contains("Built locally:") && out.contains("dirty") && out.contains("clean"), "{out}");
    // Only `down`: the upstream's checkout is used, not built.
    fs::remove_file(w.path("log")).unwrap();
    w.ok(&w.path(""), &["train", "local", "--only", "down"]);
    assert_eq!(fs::read_to_string(w.path("log")).unwrap(), format!("pin {}\nbuilt-down\n", up_root.display()));
}

#[test]
fn local_check_and_strict_and_the_trains_pre_flight() {
    let w = World::new();
    let (up, down) = two_local_projects(&w);
    let base = w.path("");
    w.ok(&base, &["train", "local", "--strict"]);

    // Dirty: --check refuses before building anything, and so does `run`.
    fs::write(up.join("README.md"), "changed\n").unwrap();
    let err = w.fails(&base, &["train", "local", "--check"]);
    assert!(err.contains("not clean") && err.contains("up: uncommitted changes: README.md"), "{err}");
    git(&up, &["checkout", "README.md"]);
    fs::write(up.join("wip.txt"), "x").unwrap();
    let err = w.fails(&base, &["train", "local", "--check"]);
    assert!(err.contains("up: uncommitted changes: wip.txt"), "{err}");
    let err = w.fails(&base, &["--yes", "train", "run"]);
    assert!(err.contains("the train does not start") && err.contains("up: uncommitted changes"), "{err}");
    assert!(!git(&up, &["ls-remote", "--tags", "origin"]).contains("up-v0.1.0"));
    // Leaving the dirty member out lets the rest through.
    w.ok(&base, &["train", "local", "--check", "--skip", "up"]);
    fs::remove_file(up.join("wip.txt")).unwrap();

    // Committed, not pushed: --check passes, --strict refuses.
    fs::write(down.join("more.txt"), "x").unwrap();
    git(&down, &["add", "more.txt"]);
    git(&down, &["commit", "-q", "-m", "more"]);
    w.ok(&base, &["train", "local", "--check"]);
    let err = w.fails(&base, &["train", "local", "--strict"]);
    assert!(err.contains("down: 1 unpushed commit(s) on 'dev-0.1.0'"), "{err}");
    assert!(w.fails(&base, &["--dry-run", "train", "run"]).contains("the train does not start"));
    git(&down, &["push", "-q"]);
    w.ok(&base, &["train", "local", "--strict"]);

    // Behind its upstream.
    git(&down, &["reset", "-q", "--hard", "HEAD~1"]);
    let err = w.fails(&base, &["train", "local", "--strict"]);
    assert!(err.contains("down: 'dev-0.1.0' is 1 commit(s) behind 'origin/dev-0.1.0'"), "{err}");
}

/// `two_projects` whose pin also records the commit (`read.commit`), with a
/// train file listing both.
fn pre_train(w: &World) -> (PathBuf, PathBuf) {
    let (up, down) = two_projects(w);
    let yaml = fs::read_to_string(down.join("release.yaml")).unwrap().replace(
        "regex: '^up=(\\S+)' }",
        "regex: '^up=(\\S+)', commit: '(?m)^commit=(\\S+)' }",
    );
    fs::write(down.join("release.yaml"), yaml).unwrap();
    git(&down, &["commit", "-q", "-am", "pin by commit"]);
    git(&down, &["push", "-q"]);
    let train = "members:\n  - { name: up, path: up }\n  - { name: down, path: down }\n";
    fs::write(w.path("release-train.yaml"), train).unwrap();
    (up, down)
}

fn remote_commit(work: &Path, tag: &str) -> String {
    let out = git(work, &["ls-remote", "origin", &format!("refs/tags/{tag}")]);
    out.split('\t').next().unwrap().to_string()
}

/// `--pre`: plain pre-releases only, the downstream pinned to the upstream's
/// `-pre` at its commit; run again, nothing is cut twice.
#[test]
fn a_pre_train_pins_downstreams_to_pre_tags() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    let base = w.path("");

    let dry = w.ok(&base, &["--dry-run", "train", "run", "--pre"]);
    assert!(dry.contains("up: release (pre-release)"), "{dry}");
    assert!(dry.contains("down: pin up to up-v0.1.0-pre; release (pre-release)"), "{dry}");

    let out = w.ok(&base, &["--yes", "train", "run", "--pre"]);
    assert!(out.contains("Pre-released: up-v0.1.0-pre, v0.1.0-pre"), "{out}");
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

    let again = w.ok(&base, &["--yes", "train", "run", "--pre"]);
    assert!(
        again.contains("up: nothing to do (pre-released at HEAD")
            && again.contains("down: nothing to do (pre-released at HEAD"),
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
    let base = w.path("");
    w.ok(&base, &["--yes", "train", "run", "--pre"]);

    fs::write(up.join("more.txt"), "more\n").unwrap();
    git(&up, &["add", "."]);
    git(&up, &["commit", "-q", "-m", "more"]);
    git(&up, &["push", "-q"]);
    w.ok(&up, &["--yes"]);
    let commit = remote_commit(&up, "up-v0.1.0-pre");
    assert_eq!(commit, git(&up, &["rev-parse", "HEAD"]));

    let pins = w.ok(&down, &["pins"]);
    assert!(pins.contains("PRE MOVED"), "{pins}");

    let out = w.ok(&base, &["--yes", "train", "run", "--pre", "--from", "down"]);
    assert!(out.contains("down: pin up to up-v0.1.0-pre; release (pre-release)"), "{out}");
    assert_eq!(
        fs::read_to_string(down.join("deps.txt")).unwrap(),
        format!("up=up-v0.1.0-pre\ncommit={commit}\n")
    );
    assert_eq!(remote_commit(&down, "v0.1.0-pre"), git(&down, &["rev-parse", "HEAD"]));
    assert!(!w.ok(&down, &["pins"]).contains("MOVED"));
    assert!(w.ok(&down, &["pin", "up", "up-v0.1.0-pre"]).contains("already pinned to up-v0.1.0-pre"));
}

/// After a pre train, the normal train releases upstreams first and re-pins
/// the downstream from the `-pre` to the release; started past the upstream,
/// it refuses to put the pin back on an older release.
#[test]
fn a_release_train_follows_a_pre_train() {
    let w = World::new();
    let (up, down) = pre_train(&w);
    let base = w.path("");
    w.ok(&base, &["--yes", "train", "run", "--pre"]);

    let err = w.fails(&base, &["--yes", "train", "run", "--from", "down"]);
    assert!(
        err.contains("pin up is on up-v0.1.0-pre, which has no release; release up in the train first"),
        "{err}"
    );
    let head = git(&down, &["rev-parse", "HEAD"]);

    w.ok(&base, &["--yes", "train", "run"]);
    assert_ne!(git(&down, &["rev-parse", "HEAD"]), head);
    let commit = remote_commit(&up, "up-v0.1.0");
    assert!(git(&up, &["ls-remote", "--tags", "origin"]).lines().any(|l| l.ends_with("refs/tags/up-v0.1.0")));
    assert_eq!(
        fs::read_to_string(down.join("deps.txt")).unwrap(),
        format!("up=up-v0.1.0\ncommit={commit}\n")
    );
    assert!(git(&down, &["ls-remote", "--tags", "origin"]).lines().any(|l| l.ends_with("refs/tags/v0.1.0")));
}
