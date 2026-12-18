//! Pins: releases of other projects a project is built against (`pins:` in
//! `release.yaml`). `release pins` shows them against the upstream's
//! releases, `release pin <name> [TAG]` re-pins one, and the release modes
//! refuse a release candidate or a release while a pin is a pre-release or
//! names a tag that is gone: a `-pre` tag moves while it is re-cut and is
//! deleted when its release is promoted, so a release pinned to one breaks.
//!
//! A pin `by: build` names the build instead: the commit it was made from and
//! its assets' SHA-256, with the final tag as a label from the start. The
//! promotion changes neither, so a candidate pinned to a candidate is right as
//! it is once that is released. `stands` says which release such a pin names
//! now; everything else goes by that.

use crate::config::{PinBy, PinCfg};
use crate::{gh, git, sh};
use crate::ui::Ui;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::path::Path;

/// The tag `pin` currently names, read from its file.
pub fn pinned(root: &Path, pin: &PinCfg) -> Result<String> {
    let path = root.join(&pin.read.file);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("pin {}: cannot read {}", pin.name, path.display()))?;
    let re = regex::Regex::new(&pin.read.regex)?;
    let caps = re.captures(&text).with_context(|| {
        format!(
            "pin {}: {} has no match for /{}/",
            pin.name,
            pin.read.file.display(),
            pin.read.regex
        )
    })?;
    Ok(caps
        .get(1)
        .map(|m| m.as_str().to_string())
        .unwrap_or_default())
}

/// The tag `pin` named at the commit or tag `rev` of the project; None when
/// the file was not there or said nothing.
pub fn pinned_at(root: &Path, pin: &PinCfg, rev: &str) -> Option<String> {
    let root = sh::path_str(root).ok()?;
    let prefix = sh::try_capture("git", &["-C", root, "rev-parse", "--show-prefix"])?;
    let file = format!("{rev}:{}", repo_path(&prefix, &pin.read.file));
    let text = sh::try_capture("git", &["-C", root, "show", &file])?;
    Some(regex::Regex::new(&pin.read.regex).ok()?.captures(&text)?.get(1)?.as_str().to_string())
}

/// The commit `pin` currently names (`read.commit`), if it records one.
pub fn pinned_commit(root: &Path, pin: &PinCfg) -> Result<Option<String>> {
    let Some(regex) = &pin.read.commit else {
        return Ok(None);
    };
    let file = pin.read.commit_file.as_ref().unwrap_or(&pin.read.file);
    let path = root.join(file);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("pin {}: cannot read {}", pin.name, path.display()))?;
    let re = regex::Regex::new(regex)?;
    Ok(re
        .captures(&text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string()))
}

/// The SHA-256 of the assets `pin` uses (`read.assets`); None if it lists none.
fn pinned_assets(root: &Path, pin: &PinCfg) -> Result<Option<Vec<String>>> {
    let Some(regex) = &pin.read.assets else {
        return Ok(None);
    };
    let path = root.join(pin.read.assets_file.as_ref().unwrap_or(&pin.read.file));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("pin {}: cannot read {}", pin.name, path.display()))?;
    let re = regex::Regex::new(regex)?;
    Ok(Some(re.captures_iter(&text).filter_map(|c| c.get(1)).map(|m| m.as_str().to_string()).collect()))
}

/// The release a pin names, as its upstream has it now.
#[derive(Debug, Clone, Default)]
pub struct Stands {
    /// What the pin says.
    pub label: String,
    /// The tag of that release. `by: build`: the `-pre` tag as long as the
    /// label's version is not released.
    pub tag: String,
    /// The tag is there.
    pub exists: bool,
    /// The pin names what the tag names now.
    pub current: bool,
    /// It named it, and that was built again since.
    pub moved: bool,
}

pub fn stands(root: &Path, pin: &PinCfg) -> Result<Stands> {
    let label = pinned(root, pin)?;
    if pin.by == PinBy::Build {
        return stands_by_build(root, pin, label);
    }
    let commit = tag_commit(pin, &label)?;
    Ok(Stands {
        tag: label.clone(),
        exists: commit.is_some(),
        current: match &commit {
            Some(c) => current_at(root, pin, &label, c)?,
            None => false,
        },
        moved: moved(root, pin, &label, commit.as_deref())?,
        label,
    })
}

fn stands_by_build(root: &Path, pin: &PinCfg, label: String) -> Result<Stands> {
    let gone = |label: String| Stands { tag: label.clone(), label, ..Stands::default() };
    let fin = final_tag(&label).to_string();
    // By the releases, not the tags: a promotion that was interrupted has
    // pushed the final tag, and its release is still the pre-release.
    let mut found = None;
    for tag in [fin.clone(), pre_tag(&fin)] {
        if let Some(r) = release_of(pin, &tag)? {
            found = Some((tag, r));
            break;
        }
    }
    let Some((tag, release)) = found else {
        return Ok(gone(label));
    };
    let Some(commit) = tag_commit(pin, &tag)? else {
        return Ok(gone(label));
    };
    let is = |c: &str, have: &str| c.eq_ignore_ascii_case(have);
    let same_commit = pinned_commit(root, pin)?.is_some_and(|have| {
        // A -pre tag that moved on is another build, whatever its release
        // still says; a released one was built before its tag was made.
        is(&commit, &have) || (!is_pre(&tag) && release.built_commit().is_some_and(|b| is(&b, &have)))
    });
    let same_assets = pinned_assets(root, pin)?.is_none_or(|l| !l.is_empty() && l.iter().all(|d| release.has_digest(d)));
    let current = label == fin && same_commit && same_assets;
    Ok(Stands { label, tag, exists: true, current, moved: !current })
}

/// The published release `tag` of the pin's upstream: a final one for a final
/// tag, a pre-release for a `-pre` one.
fn release_of(pin: &PinCfg, tag: &str) -> Result<Option<gh::Release>> {
    let r = gh::view_of(&pin.repo, tag).with_context(|| format!("pin {}", pin.name))?;
    Ok(r.filter(|r| !r.is_draft && r.is_prerelease == is_pre(tag)))
}

/// What `pin` says once it is pinned to `tag`.
fn label_for<'t>(pin: &PinCfg, tag: &'t str) -> &'t str {
    if pin.by == PinBy::Build { final_tag(tag) } else { tag }
}

/// `update` of `pin` for `tag`.
pub fn update_command(pin: &PinCfg, tag: &str) -> String {
    pin.update.replace("{tag}", label_for(pin, tag)).replace("{from}", tag)
}

/// Whether `pin` names `tag` at `commit` (the tag's commit on the upstream's
/// remote). A pin without `read.commit` is current when it names the tag,
/// except a `-pre` tag: that one may have moved, and nothing says it has not.
fn current_at(root: &Path, pin: &PinCfg, tag: &str, commit: &str) -> Result<bool> {
    if pinned(root, pin)? != tag {
        return Ok(false);
    }
    match pinned_commit(root, pin)? {
        Some(c) => Ok(c.eq_ignore_ascii_case(commit)),
        None => Ok(pin.read.commit.is_none() && !is_pre(tag)),
    }
}

/// Whether the `-pre` tag `tag` the pin names was re-cut since: the commit the
/// pin records is not `now`, the tag's.
fn moved(root: &Path, pin: &PinCfg, tag: &str, now: Option<&str>) -> Result<bool> {
    let Some(now) = now.filter(|_| is_pre(tag)) else {
        return Ok(false);
    };
    Ok(pinned_commit(root, pin)?.is_some_and(|had| !now.eq_ignore_ascii_case(&had)))
}

/// The pre-release tag of the final tag `tag`.
pub fn pre_tag(tag: &str) -> String {
    format!("{tag}-pre")
}

/// The final tag of `tag`, final or `-pre`.
fn final_tag(tag: &str) -> &str {
    tag.strip_suffix("-pre").unwrap_or(tag)
}

pub fn is_pre(tag: &str) -> bool {
    tag.ends_with("-pre")
}

/// "X.Y.Z" of "<prefix>vX.Y.Z[-pre]" as numbers, for ordering; None for
/// another product's tag or one that is no version.
pub fn version_of(tag: &str, prefix: &str) -> Option<Vec<u64>> {
    let v = tag.strip_prefix(prefix)?.strip_prefix('v')?;
    let v = v.strip_suffix("-pre").unwrap_or(v);
    v.split('.').map(|n| n.parse().ok()).collect()
}

/// The newest version among `tags`, those of other products left out.
pub fn newest<'a>(tags: impl Iterator<Item = &'a str>, prefix: &str) -> Option<String> {
    tags.filter_map(|t| version_of(t, prefix).map(|v| (v, t))).max().map(|(_, t)| t.to_string())
}

/// Whether `new` is a later version than `pinned`, or the release of the
/// pre-release it names; None when one of them is no version.
pub fn supersedes(new: &str, pinned: &str, prefix: &str) -> Option<bool> {
    let (new, have) = (version_of(new, prefix)?, version_of(pinned, prefix)?);
    Some(new > have || (new == have && is_pre(pinned)))
}

/// `f` of every pin, in their order. All at the same time: each asks its
/// upstream's remote.
pub fn each<T: Send>(pins: &[PinCfg], f: impl Fn(&PinCfg) -> Result<T> + Sync) -> Vec<Result<T>> {
    std::thread::scope(|s| {
        let threads: Vec<_> = pins.iter().map(|p| s.spawn(|| f(p))).collect();
        threads.into_iter().map(|t| t.join().expect("reading a pin")).collect()
    })
}

/// The upstream's newest final release and newest pre-release of the pin's
/// product, from its GitHub releases.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Upstream {
    pub final_tag: Option<String>,
    pub pre_tag: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListedRelease {
    tag_name: String,
    is_prerelease: bool,
}

pub fn upstream(pin: &PinCfg) -> Result<Upstream> {
    let json = sh::capture(
        "gh",
        &[
            "release",
            "list",
            "-R",
            &pin.repo,
            "--limit",
            "200",
            "--json",
            "tagName,isPrerelease",
        ],
    )
    .with_context(|| format!("pin {}: cannot list the releases of {}", pin.name, pin.repo))?;
    let list: Vec<ListedRelease> =
        serde_json::from_str(&json).context("gh release list: unexpected answer")?;
    let newest = |pre: bool| {
        let tags = list.iter().filter(|r| r.is_prerelease == pre).map(|r| r.tag_name.as_str());
        newest(tags.filter(|t| is_pre(t) == pre), &pin.tag_prefix)
    };
    Ok(Upstream {
        final_tag: newest(false),
        pre_tag: newest(true),
    })
}

/// The commit `tag` names on the upstream's remote, in the remote's own
/// object format (40 or 64 hex digits); None when there is no such tag.
pub fn tag_commit(pin: &PinCfg, tag: &str) -> Result<Option<String>> {
    let plain = format!("refs/tags/{tag}");
    let peeled = format!("{plain}^{{}}");
    let mut tags = git::remote_tags(Path::new("."), &pin.remote(), &[&plain, &peeled])
        .with_context(|| format!("pin {}: cannot read the tags of {}", pin.name, pin.remote()))?;
    let Some(sha) = tags.remove(tag) else {
        return Ok(None);
    };
    if !(sha.len() == 40 || sha.len() == 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!(
            "pin {}: {} answers `{sha}` for {tag}, which is no commit id",
            pin.name,
            pin.remote()
        );
    }
    Ok(Some(sha))
}

/// One line of `release pins`.
#[derive(Debug, Clone)]
pub struct Status {
    pub pinned: String,
    pub upstream: Upstream,
    /// The pinned tag exists on the upstream's remote.
    pub exists: bool,
    /// The pinned `-pre` tag was re-cut since: the pin's commit is not the
    /// tag's any more. `by: build`: the release is another build.
    pub moved: bool,
}

impl Status {
    /// Flags: PRE (a pre-release), MOVED (re-cut since it was pinned), GONE
    /// (no such tag), STALE (a newer final release exists).
    pub fn flags(&self, prefix: &str) -> Vec<&'static str> {
        let mut f = Vec::new();
        if is_pre(&self.pinned) {
            f.push("PRE");
        }
        if self.moved {
            f.push("MOVED");
        }
        if !self.exists {
            f.push("GONE");
        }
        if self.upstream.final_tag.as_ref().is_some_and(|t| supersedes(t, &self.pinned, prefix).unwrap_or(false)) {
            f.push("STALE");
        }
        f
    }
}

pub fn status(root: &Path, pin: &PinCfg) -> Result<Status> {
    let s = stands(root, pin)?;
    Ok(Status { pinned: s.tag, exists: s.exists, moved: s.moved, upstream: upstream(pin)? })
}

/// `release pins`.
pub fn print_status(root: &Path, pins: &[PinCfg]) -> Result<()> {
    if pins.is_empty() {
        println!("No pins in release.yaml.");
        return Ok(());
    }
    for (pin, s) in pins.iter().zip(each(pins, |p| status(root, p))) {
        let s = s?;
        let flags = s.flags(&pin.tag_prefix);
        println!(
            "{:<12} {:<24} latest {:<24} pre {:<24} {}",
            pin.name,
            s.pinned,
            s.upstream.final_tag.as_deref().unwrap_or("-"),
            s.upstream.pre_tag.as_deref().unwrap_or("-"),
            if flags.is_empty() {
                "ok".to_string()
            } else {
                flags.join(" ")
            }
        );
    }
    Ok(())
}

/// The guard of the release modes. `strict` (`--rc`, `--release`): a pin to a
/// pre-release or to a tag that is gone is refused, as is one `by: build` to
/// another build than the released one. Otherwise (a plain pre-release) it is
/// a warning.
pub fn guard(root: &Path, pins: &[PinCfg], strict: bool) -> Result<()> {
    let problem = |pin: &PinCfg| -> Result<Option<String>> {
        if pin.by == PinBy::Build {
            return Ok(build_problem(pin, &stands(root, pin)?));
        }
        let tag = pinned(root, pin)?;
        if is_pre(&tag) {
            return Ok(Some(format!(
                "pin {} is the pre-release {tag}, whose tag moves and is deleted when it is released: \
                 `release pin {}` once {} has its release",
                pin.name, pin.name, pin.repo
            )));
        }
        let there = tag_commit(pin, &tag)?.is_some();
        Ok((!there).then(|| format!("pin {}: {} has no tag {tag}", pin.name, pin.remote())))
    };
    let problems: Vec<String> = each(pins, problem).into_iter().filter_map(Result::transpose).collect::<Result<_>>()?;
    if problems.is_empty() {
        return Ok(());
    }
    if strict {
        bail!("{}", problems.join("\n  "));
    }
    for p in problems {
        eprintln!("Warning: {p}");
    }
    Ok(())
}

/// What keeps a pin `by: build` from being released.
fn build_problem(pin: &PinCfg, s: &Stands) -> Option<String> {
    let (name, tag) = (&pin.name, &s.tag);
    if !s.exists {
        Some(format!("pin {name}: {} has no release {tag}", pin.repo))
    } else if !s.current {
        Some(format!("pin {name} names another build than {tag} of {}:  release pin {name} {tag}", pin.repo))
    } else if is_pre(tag) {
        Some(format!("pin {name} is the pre-release {tag}: release that first; the pin can stay as it is"))
    } else {
        None
    }
}

/// A tag safe to put into a shell command line.
fn check_tag(tag: &str) -> Result<()> {
    if tag.is_empty()
        || !tag
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-/+".contains(&b))
    {
        bail!("`{tag}` is not a tag name");
    }
    Ok(())
}

/// The paths git sees changed or new in the whole repository, relative to
/// its top.
fn changed_paths(root: &Path) -> Result<Vec<String>> {
    let top = |args: &[&str]| -> Result<Vec<String>> {
        Ok(git::capture_in(root, args)?
            .lines()
            .map(str::to_string)
            .filter(|l| !l.is_empty())
            .collect())
    };
    let mut paths = top(&["diff", "--name-only", "HEAD", "--", ":/"])?;
    paths.extend(top(&[
        "ls-files",
        "--others",
        "--exclude-standard",
        "--full-name",
        "--",
        ":/",
    ])?);
    Ok(paths)
}

/// `release pin <name> [TAG]`: re-pin to `tag` (default: the upstream's
/// newest final release), check that `update` changed only the pin's files,
/// commit and push. Returns the tag, or None when the pin already named it.
pub fn repin(ui: &Ui, root: &Path, pin: &PinCfg, tag: Option<&str>) -> Result<Option<String>> {
    let tag = match tag {
        Some(t) => t.to_string(),
        None => upstream(pin)?.final_tag.with_context(|| {
            format!(
                "pin {}: {} has no release of its own yet",
                pin.name, pin.repo
            )
        })?,
    };
    check_tag(&tag)?;
    if version_of(&tag, &pin.tag_prefix).is_none() {
        bail!(
            "pin {}: {tag} is no release tag of {} (prefix `{}v`)",
            pin.name,
            pin.repo,
            pin.tag_prefix
        );
    }
    let commit = tag_commit(pin, &tag)?
        .with_context(|| format!("pin {}: {} has no tag {tag}", pin.name, pin.remote()))?;
    let is_current = || match pin.by {
        PinBy::Tag => current_at(root, pin, &tag, &commit),
        PinBy::Build => stands(root, pin).map(|s| s.current && s.tag == tag),
    };
    if pin.by == PinBy::Build {
        let release = release_of(pin, &tag)?
            .with_context(|| format!("pin {}: {} has no release {tag}", pin.name, pin.repo))?;
        if is_pre(&tag) && !release.built_commit().is_some_and(|b| b.eq_ignore_ascii_case(&commit)) {
            bail!("pin {}: the build of {tag} in {} is not finished", pin.name, pin.repo);
        }
    }
    if is_current()? {
        println!("{}: already pinned to {tag}.", pin.name);
        return Ok(None);
    }
    if is_pre(&tag) && pin.read.commit.is_none() {
        eprintln!(
            "Warning: pin {}: the tag {tag} moves when its pre-release is cut again, and the pin does not record its \
             commit (`read.commit`): nothing will tell that it is outdated",
            pin.name
        );
    }
    let before = changed_paths(root)?;
    if !before.is_empty() {
        bail!(
            "pin {}: the working tree has changes ({}); commit or stash them first",
            pin.name,
            before.join(", ")
        );
    }
    let cmd = update_command(pin, &tag).replace("{commit}", &commit);
    let label = label_for(pin, &tag);
    let subject = crate::state::pin_subject(&pin.name, &tag);
    if ui.dry_run {
        println!("[dry-run] {cmd}");
        println!(
            "[dry-run] would commit \"{subject}\" and push"
        );
        return Ok(Some(tag));
    }
    println!("$ {cmd}");
    sh::run(
        "bash",
        &[
            "-c",
            &format!("cd {} && {cmd}", sh::quote(sh::path_str(root)?)),
        ],
    )
    .with_context(|| {
        format!(
            "pin {}: the update command failed; nothing is committed",
            pin.name
        )
    })?;
    let prefix = git::capture_in(root, &["rev-parse", "--show-prefix"])?;
    let changed = changed_paths(root)?;
    let outside: Vec<&str> = changed.iter().map(String::as_str).filter(|p| !writes(pin, &prefix, p)).collect();
    if !outside.is_empty() {
        bail!(
            "pin {}: the update changed files outside `files` ({}); nothing is committed",
            pin.name,
            outside.join(", ")
        );
    }
    if pinned(root, pin)? != label {
        bail!(
            "pin {}: after the update, {} still does not name {label}; nothing is committed",
            pin.name,
            pin.read.file.display()
        );
    }
    if pin.by == PinBy::Build && !is_current()? {
        bail!(
            "pin {}: after the update, read.commit and read.assets do not give the build of {tag} ({commit}); nothing is committed",
            pin.name
        );
    }
    if changed.is_empty() {
        // A -pre tag re-pinned without a way to tell its commit: it had not moved.
        println!("{}: already pinned to {tag} ({}); nothing changed.", pin.name, &commit[..12]);
        return Ok(None);
    }
    if pin.read.commit.is_some()
        && !pinned_commit(root, pin)?.is_some_and(|c| c.eq_ignore_ascii_case(&commit))
    {
        bail!(
            "pin {}: after the update, read.commit does not give {commit}; nothing is committed",
            pin.name
        );
    }
    let root_s = sh::path_str(root)?;
    let mut add = vec!["-C", root_s, "add", "--"];
    let files: Vec<String> = pin.files.iter().map(|f| f.display().to_string()).collect();
    add.extend(files.iter().map(String::as_str));
    sh::run("git", &add)?;
    sh::run(
        "git",
        &[
            "-C",
            root_s,
            "commit",
            "-q",
            "-m",
            &subject,
        ],
    )?;
    sh::run("git", &["-C", root_s, "push", "-q"])?;
    println!("{}: pinned to {tag} ({}).", pin.name, &commit[..12]);
    Ok(Some(tag))
}

/// Whether `path` (from the repository's top) is one the pin of the project
/// `prefix` deep in its repository writes.
pub fn writes(pin: &PinCfg, prefix: &str, path: &str) -> bool {
    pin.files.iter().map(|f| repo_path(prefix, f)).any(|f| path == f || path.starts_with(&format!("{f}/")))
}

/// `file` (relative to a project directory `prefix` deep in its repository,
/// and possibly leaving it with `..`) as git names it: from the top.
pub fn repo_path(prefix: &str, file: &Path) -> String {
    let mut parts: Vec<String> = prefix.split('/').filter(|s| !s.is_empty()).map(String::from).collect();
    for c in file.components() {
        match c {
            std::path::Component::ParentDir => {
                parts.pop();
            }
            std::path::Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            _ => {}
        }
    }
    parts.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_and_flags() {
        assert_eq!(version_of("v0.9.0-pre", ""), Some(vec![0, 9, 0]));
        assert_eq!(
            version_of("calc-u-1600-v1.2.3", "calc-u-1600-"),
            Some(vec![1, 2, 3])
        );
        assert_eq!(version_of("calc-u-59-v1.2.3", "calc-u-1600-"), None);
        assert_eq!(version_of("vX", ""), None);
        let s = |pinned: &str, fin: Option<&str>, exists| Status {
            pinned: pinned.into(),
            upstream: Upstream {
                final_tag: fin.map(String::from),
                pre_tag: None,
            },
            exists,
            moved: false,
        };
        assert_eq!(
            s("v0.9.0-pre", Some("v0.9.0"), false).flags(""),
            ["PRE", "GONE", "STALE"]
        );
        assert_eq!(
            s("v0.9.0", Some("v0.9.0"), true).flags(""),
            Vec::<&str>::new()
        );
        assert_eq!(s("v0.8.0", Some("v0.10.0"), true).flags(""), ["STALE"]);
        assert_eq!(s("v0.10.0-pre", Some("v0.9.0"), true).flags(""), ["PRE"]);
        let moved = Status { moved: true, ..s("v0.10.0-pre", Some("v0.9.0"), true) };
        assert_eq!(moved.flags(""), ["PRE", "MOVED"]);
        assert!(check_tag("v1.0.0; rm -rf /").is_err() && check_tag("calc-u-1600-v1.0.0").is_ok());
        assert_eq!(repo_path("products/a/", Path::new("../../vendor/x/")), "vendor/x");
        assert_eq!(repo_path("", Path::new("./Cargo.lock")), "Cargo.lock");
    }
}
