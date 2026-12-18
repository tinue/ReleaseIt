//! The tag `simplified`: the code was simplified up to there. `--rc` wants it
//! current, and looks at nothing but the tag. It is local and never pushed;
//! a repository has one, however many products it holds.

use crate::git;
use crate::state::is_own_commit;
use crate::ui::Ui;
use anyhow::Result;
use std::path::Path;

const TAG: &str = "simplified";
/// Never a branch of that name.
const REF: &str = "refs/tags/simplified";

/// Why the tag is not current in the repository at `root`; None when it is:
/// on HEAD, or with only ReleaseIt's own commits after it.
pub fn problem(root: &Path) -> Result<Option<String>> {
    if git::capture_in(root, &["tag", "--list", TAG])?.is_empty() {
        return Ok(Some(format!("there is no local tag '{TAG}'")));
    }
    if !git::head_contains(root, REF)? {
        return Ok(Some(format!("the tag '{TAG}' is not in this branch's history")));
    }
    let log = git::capture_in(root, &["log", "--format=%H %s", &format!("{REF}..HEAD")])?;
    let n = log.lines().filter(|l| !is_own_commit(l.split_once(' ').map_or("", |(_, s)| s))).count();
    Ok((n > 0).then(|| format!("{n} commit(s) since the tag '{TAG}'")))
}

/// What to do about a `problem`; `release`: the command that can override it.
pub fn remedy(release: &str) -> String {
    format!("simplify, then `git tag -f {TAG} HEAD`; or go on without:  {release} --mark-simplified")
}

/// Put the tag on HEAD.
pub fn mark(ui: &Ui) -> Result<()> {
    ui.run("git", &["tag", "-f", TAG, "HEAD"])
}
