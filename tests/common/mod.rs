//! A fake `gh` on PATH for the end-to-end tests: each test file passes its
//! own script, which keeps state in $GH_STATE and logs to $GH_STATE/log.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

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
