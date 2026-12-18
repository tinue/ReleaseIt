//! A fake `gh` on PATH for the end-to-end tests: a script that keeps state in
//! $GH_STATE and logs to $GH_STATE/log.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[allow(dead_code)] // renew_certs has its own
pub const FAKE_GH: &str = r#"#!/bin/bash
# State: $GH_STATE/<tag>.json per release; $GH_STATE/list-<owner>_<repo>.json
# answers `release list -R owner/repo`. Log: $GH_STATE/log.
echo "$*" >> "$GH_STATE/log"
case "$1 $2" in
  "auth status") ! [ -e "$GH_STATE/no-login" ] ;;
  "release view")
    if [ -e "$GH_STATE/no-login" ]; then echo "HTTP 401: Bad credentials" >&2; exit 1; fi
    f="$GH_STATE/$3.json"; [ -f "$f" ] || { echo "release not found" >&2; exit 1; }
    # $GH_STATE/digest: the SHA-256 of an asset every release has.
    if [ -e "$GH_STATE/digest" ]; then
      sed "s#\"assets\":\[#&{\"name\":\"lib\",\"digest\":\"sha256:$(cat "$GH_STATE/digest")\"}#" "$f" > "$GH_STATE/view.tmp.$$"; f="$GH_STATE/view.tmp.$$"; fi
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
  "workflow run")
    # Recent gh reports the run it started; older gh (no-run-url) does not.
    if [ ! -e "$GH_STATE/no-run-url" ]; then echo "https://github.com/me/demo/actions/runs/43"; fi ;;
  "workflow view") if [ -e "$GH_STATE/no-workflow" ]; then exit 1; fi ;;
  "run list")
    if [ -e "$GH_STATE/runs.json" ]; then cat "$GH_STATE/runs.json"; exit 0; fi
    echo "[{\"databaseId\":7,\"headSha\":\"old\",\"createdAt\":\"2000-01-01T00:00:00Z\"},{\"databaseId\":42,\"headSha\":\"$(git rev-parse HEAD)\",\"headBranch\":\"dev\",\"createdAt\":\"$(date -u +%Y-%m-%dT%H:%M:%SZ)\"}]" ;;
  "run watch")
    # watch-404: GitHub doesn't know the run yet, once.
    if [ -e "$GH_STATE/watch-404" ]; then rm "$GH_STATE/watch-404"; exit 1; fi
    # run-ended holds how a run that failed ended, until it is re-run.
    [ ! -e "$GH_STATE/run-ended" ] && { [ "$3" = 42 ] || [ "$3" = 43 ]; } ;;
  "run rerun") rm "$GH_STATE/run-ended" ;;
  "run view")
    if [ -e "$GH_STATE/view-404" ]; then rm "$GH_STATE/view-404"; exit 1; fi
    if [ -e "$GH_STATE/run-ended" ]; then
      echo "{\"status\":\"completed\",\"conclusion\":\"$(cat "$GH_STATE/run-ended")\",\"jobs\":[]}"; exit 0; fi
    sha=$(cat "$GH_STATE/run-sha" 2>/dev/null || git rev-parse v0.1.0-pre)
    echo "{\"headSha\":\"$sha\",\"workflowName\":\"Build\",\"event\":\"workflow_dispatch\",\"status\":\"in_progress\",\"url\":\"https://x/runs/$3\",\"conclusion\":null,\"jobs\":[]}" ;;
  "run download")
    mkdir -p "$5/app-linux" && echo elf > "$5/app-linux/App-0.1.0.AppImage" ;;
  *) echo "fake gh: unsupported: $*" >&2; exit 2 ;;
esac
"#;

#[allow(dead_code)] // not every test file has repositories
pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git").current_dir(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub struct FakeGh {
    pub state: PathBuf,
    bin: PathBuf,
    path: String,
}

impl FakeGh {
    /// Install `script` as `gh` under `dir`.
    pub fn install(dir: &Path, script: &str) -> Self {
        let (bin, state) = (dir.join("bin"), dir.join("gh"));
        fs::create_dir_all(&state).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
        let gh = FakeGh { bin, state, path };
        gh.add_tool("gh", script);
        gh
    }

    /// Install `script` as another tool on the same PATH.
    pub fn add_tool(&self, name: &str, script: &str) {
        fs::create_dir_all(&self.bin).unwrap();
        let tool = self.bin.join(name);
        fs::write(&tool, script).unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Run `cmd` with this `gh` first on PATH; echo its output for failing tests.
    pub fn run(&self, cmd: &mut Command) -> Output {
        // The project list next to the test's checkouts (only there if the
        // test makes one), never the real one.
        let list = self.state.parent().unwrap().join("1-ProjectList/repositories.yaml");
        let out = cmd
            .env("PATH", &self.path)
            .env("GH_STATE", &self.state)
            .env("RELEASEIT_PROJECT_LIST", list)
            .env("RELEASEIT_POLL_SECS", "0")
            .output()
            .unwrap();
        eprintln!(
            "--- {:?}\n{}{}",
            cmd.get_args().collect::<Vec<_>>(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        out
    }

    #[allow(dead_code)] // not every test file reads the log
    pub fn log(&self) -> String {
        fs::read_to_string(self.state.join("log")).unwrap_or_default()
    }
}

#[allow(dead_code)] // renew_certs has no repository
/// The code is simplified up to here.
pub fn simplified(work: &Path) {
    git(work, &["tag", "-f", "simplified"]);
}
