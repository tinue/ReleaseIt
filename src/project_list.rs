//! The project list: `repositories.yaml` in `~/Development/1-ProjectList`
//! names every checkout and the branch it should be on. `release --next`
//! cuts a new dev branch, so it updates the repository's `branch=` line there
//! and commits (and pushes) that one file.
//!
//! The file is edited line by line, so its comments and layout stay. An entry
//! looks like
//!
//! ```yaml
//!     - ReleaseIt:
//!       - dir=misc/ReleaseIt
//!       - branch=dev-0.4.1
//! ```
//!
//! `dir=` is relative to the folder that holds `1-ProjectList` (and defaults
//! to the entry's name); a missing `branch=` means `default_branch`.
//! `RELEASEIT_PROJECT_LIST` names another file (tests).

use crate::sh;
use crate::ui::Ui;
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

const FILE: &str = "repositories.yaml";

/// The project list file, if there is one.
pub fn path() -> Option<PathBuf> {
    let p = match std::env::var_os("RELEASEIT_PROJECT_LIST") {
        Some(p) => PathBuf::from(p),
        None => PathBuf::from(std::env::var_os("HOME")?).join("Development/1-ProjectList").join(FILE),
    };
    p.is_file().then_some(p)
}

/// Record that the checkout at `repo_root` is now on `branch`. Never fails
/// the release: problems are printed as warnings.
pub fn record_branch(ui: &Ui, repo_root: &Path, branch: &str) {
    let Some(file) = path() else { return };
    if let Err(e) = record_in(ui, &file, repo_root, branch) {
        println!("  Warning: could not update the project list {}: {e:#}", file.display());
    }
}

fn record_in(ui: &Ui, file: &Path, repo_root: &Path, branch: &str) -> Result<()> {
    let list_dir = file.parent().context("no parent folder")?;
    // `dir=` is relative to the folder that holds the project list's repository.
    let base = list_dir.parent().context("no base folder")?;
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let Ok(rel) = canon(repo_root).strip_prefix(canon(base)).map(Path::to_path_buf) else {
        return Ok(()); // not one of the listed checkouts
    };
    let rel = sh::path_str(&rel)?.to_string();

    let text = std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let Some((name, new)) = set_branch(&text, &rel, branch) else {
        println!("  The project list has no entry for {rel}; not updated.");
        return Ok(());
    };
    if new == text {
        return Ok(());
    }

    let git_dir = sh::path_str(list_dir)?;
    let fname = file.file_name().and_then(|f| f.to_str()).context("bad file name")?;
    // Only a file without changes of its own is committed; otherwise the
    // edit is left for whoever is changing it.
    let was_clean = sh::succeeds("git", &["-C", git_dir, "diff", "--quiet", "HEAD", "--", fname]);
    ui.act(&format!("would set {name} to branch={branch} in {}", file.display()), || {
        std::fs::write(file, &new).with_context(|| format!("cannot write {}", file.display()))
    })?;
    if !was_clean {
        println!("  {} has other uncommitted changes: updated, not committed.", file.display());
        return Ok(());
    }
    ui.run("git", &["-C", git_dir, "commit", "-q", "-m", &format!("{name}: {branch}"), "--", fname])?;
    ui.run("git", &["-C", git_dir, "push", "-q"])?;
    println!("  Project list: {name} is on {branch}.");
    Ok(())
}

/// The entry for checkout `rel` set to `branch`: the entry's name and the new
/// text, or None if no entry has that directory.
pub fn set_branch(text: &str, rel: &str, branch: &str) -> Option<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let default_branch = lines
        .iter()
        .find_map(|l| l.strip_prefix("default_branch:"))
        .and_then(|v| v.split('#').next())
        .map(|v| v.trim().to_string())
        .unwrap_or_else(|| "main".into());

    for (i, line) in lines.iter().enumerate() {
        let Some((indent, name)) = entry_header(line) else { continue };
        // The entry's own arguments: `- key=value` lines one level deeper.
        // Deeper ones (worktrees) are not its own.
        let mut args = Vec::new(); // (line index, key, value)
        let mut arg_indent = None;
        let mut end = i + 1;
        while end < lines.len() {
            let l = lines[end];
            let ind = l.len() - l.trim_start().len();
            if !l.trim().is_empty() && ind <= indent {
                break;
            }
            if let Some(kv) = l.trim_start().strip_prefix("- ")
                && *arg_indent.get_or_insert(ind) == ind
                && let Some((k, v)) = kv.split('#').next().unwrap_or("").trim().split_once('=')
            {
                args.push((end, k.to_string(), v.to_string()));
            }
            end += 1;
        }
        let dir = args.iter().find(|a| a.1 == "dir").map_or(name.as_str(), |a| a.2.as_str());
        if !dir.eq_ignore_ascii_case(rel) {
            continue;
        }

        let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let existing = args.iter().find(|a| a.1 == "branch");
        match (existing, branch == default_branch) {
            (Some((at, _, _)), true) => {
                out.remove(*at);
            }
            (Some((at, _, old)), false) => {
                out[*at] = out[*at].replacen(&format!("branch={old}"), &format!("branch={branch}"), 1);
            }
            (None, true) => {}
            (None, false) => {
                // After `dir=`, or right under the header.
                let after = args.iter().find(|a| a.1 == "dir").map_or(i, |a| a.0);
                let pad = " ".repeat(arg_indent.unwrap_or(indent + 2));
                out.insert(after + 1, format!("{pad}- branch={branch}"));
            }
        }
        let mut new = out.join("\n");
        if text.ends_with('\n') {
            new.push('\n');
        }
        return Some((name, new));
    }
    None
}

/// `    - Name:   # comment` → (indent, "Name").
fn entry_header(line: &str) -> Option<(usize, String)> {
    let indent = line.len() - line.trim_start().len();
    let rest = line.trim_start().strip_prefix("- ")?;
    let rest = rest.split('#').next()?.trim_end();
    let name = rest.strip_suffix(':')?;
    if name.is_empty() || name.contains([' ', '=', ':']) {
        return None;
    }
    Some((indent, name.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const YAML: &str = "default_branch: main         # comment
repositories:
  calc_u:
    - Calc-U:                # Monorepo
      - dir=calc-u/Calc-U
      - worktrees:
        - branch=appstore
          dir=products/calc-u-59/appstore
    - Calc-U-SDK:            # Private
      - dir=calc-u/Calc-U-SDK
      - branch=dev-1.1.0
  top:
    - 1-ProjectList:
";

    #[test]
    fn replaces_an_existing_branch() {
        let (name, new) = set_branch(YAML, "calc-u/Calc-U-SDK", "dev-1.2.0").unwrap();
        assert_eq!(name, "Calc-U-SDK");
        assert!(new.contains("      - dir=calc-u/Calc-U-SDK\n      - branch=dev-1.2.0\n  top:"), "{new}");
        assert!(!new.contains("dev-1.1.0"));
    }

    #[test]
    fn inserts_after_dir_and_ignores_worktree_branches() {
        let (_, new) = set_branch(YAML, "calc-u/Calc-U", "dev-2.0.0").unwrap();
        assert!(new.contains("      - dir=calc-u/Calc-U\n      - branch=dev-2.0.0\n      - worktrees:\n        - branch=appstore\n"), "{new}");
    }

    #[test]
    fn default_branch_drops_the_line() {
        let (_, new) = set_branch(YAML, "calc-u/Calc-U-SDK", "main").unwrap();
        assert!(new.contains("      - dir=calc-u/Calc-U-SDK\n  top:"), "{new}");
        let (_, same) = set_branch(YAML, "calc-u/Calc-U", "main").unwrap();
        assert_eq!(same, YAML);
    }

    #[test]
    fn dir_defaults_to_the_name() {
        let (_, new) = set_branch(YAML, "1-ProjectList", "dev").unwrap();
        assert!(new.ends_with("    - 1-ProjectList:\n      - branch=dev\n"), "{new}");
    }

    #[test]
    fn unknown_directory() {
        assert!(set_branch(YAML, "misc/Other", "dev").is_none());
    }
}
