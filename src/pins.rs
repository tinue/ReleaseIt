//! Pins: releases of other projects a project is built against (`pins:` in
//! `release.yaml`). `release pins` shows them against the upstream's
//! releases, `release pin <name> [TAG]` re-pins one, and the release modes
//! refuse a release candidate or a release while a pin is a pre-release or
//! names a tag that is gone: a `-pre` tag moves while it is re-cut and is
//! deleted when its release is promoted, so a release pinned to one breaks.

use crate::config::PinCfg;
use crate::sh;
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
        list.iter()
            .filter(|r| r.is_prerelease == pre && is_pre(&r.tag_name) == pre)
            .filter_map(|r| {
                version_of(&r.tag_name, &pin.tag_prefix).map(|v| (v, r.tag_name.clone()))
            })
            .max()
            .map(|(_, t)| t)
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
    let out = sh::capture("git", &["ls-remote", &pin.remote(), &plain, &peeled])
        .with_context(|| format!("pin {}: cannot read the tags of {}", pin.name, pin.remote()))?;
    let refs: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
    let pick = |name: &str| {
        refs.iter()
            .find(|(_, r)| *r == name)
            .map(|(sha, _)| sha.to_string())
    };
    let Some(sha) = pick(&peeled).or_else(|| pick(&plain)) else {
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
    pub name: String,
    pub pinned: String,
    pub upstream: Upstream,
    /// The pinned tag exists on the upstream's remote.
    pub exists: bool,
}

impl Status {
    /// Flags: PRE (a pre-release), GONE (no such tag), STALE (a newer final
    /// release exists).
    pub fn flags(&self, prefix: &str) -> Vec<&'static str> {
        let mut f = Vec::new();
        if is_pre(&self.pinned) {
            f.push("PRE");
        }
        if !self.exists {
            f.push("GONE");
        }
        let newer = match (&self.upstream.final_tag, version_of(&self.pinned, prefix)) {
            (Some(fin), Some(have)) => version_of(fin, prefix)
                .is_some_and(|v| v > have || (v == have && is_pre(&self.pinned))),
            _ => false,
        };
        if newer {
            f.push("STALE");
        }
        f
    }
}

pub fn status(root: &Path, pin: &PinCfg) -> Result<Status> {
    let pinned = pinned(root, pin)?;
    Ok(Status {
        name: pin.name.clone(),
        exists: tag_commit(pin, &pinned)?.is_some(),
        upstream: upstream(pin)?,
        pinned,
    })
}

/// `release pins`.
pub fn print_status(root: &Path, pins: &[PinCfg]) -> Result<()> {
    if pins.is_empty() {
        println!("No pins in release.yaml.");
        return Ok(());
    }
    for pin in pins {
        let s = status(root, pin)?;
        let flags = s.flags(&pin.tag_prefix);
        println!(
            "{:<12} {:<24} latest {:<24} pre {:<24} {}",
            s.name,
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
/// pre-release or to a tag that is gone is refused. Otherwise (a plain
/// pre-release) it is a warning.
pub fn guard(root: &Path, pins: &[PinCfg], strict: bool) -> Result<()> {
    let mut problems = Vec::new();
    for pin in pins {
        let tag = pinned(root, pin)?;
        if is_pre(&tag) {
            problems.push(format!(
                "pin {} is the pre-release {tag}, whose tag moves and is deleted when it is released: \
                 `release pin {}` once {} has its release",
                pin.name, pin.name, pin.repo
            ));
        } else if tag_commit(pin, &tag)?.is_none() {
            problems.push(format!(
                "pin {}: {} has no tag {tag}",
                pin.name,
                pin.remote()
            ));
        }
    }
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
        let out = sh::capture("git", &[&["-C", sh::path_str(root)?], args].concat())?;
        Ok(out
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
    if pinned(root, pin)? == tag {
        println!("{}: already pinned to {tag}.", pin.name);
        return Ok(None);
    }
    let before = changed_paths(root)?;
    if !before.is_empty() {
        bail!(
            "pin {}: the working tree has changes ({}); commit or stash them first",
            pin.name,
            before.join(", ")
        );
    }
    let cmd = pin
        .update
        .replace("{tag}", &tag)
        .replace("{commit}", &commit);
    if ui.dry_run {
        println!("[dry-run] {cmd}");
        println!(
            "[dry-run] would commit \"Pin {} to {tag}\" and push",
            pin.name
        );
        return Ok(Some(tag));
    }
    println!("$ {cmd}");
    sh::run(
        "bash",
        &[
            "-c",
            &format!("cd {} && {cmd}", shell_quote(sh::path_str(root)?)),
        ],
    )
    .with_context(|| {
        format!(
            "pin {}: the update command failed; nothing is committed",
            pin.name
        )
    })?;
    let prefix = sh::capture(
        "git",
        &["-C", sh::path_str(root)?, "rev-parse", "--show-prefix"],
    )?;
    let allowed: Vec<String> = pin
        .files
        .iter()
        .map(|f| repo_path(&prefix, f))
        .collect();
    let changed = changed_paths(root)?;
    let outside: Vec<&String> = changed
        .iter()
        .filter(|p| {
            !allowed
                .iter()
                .any(|a| *p == a || p.starts_with(&format!("{}/", a.trim_end_matches('/'))))
        })
        .collect();
    if !outside.is_empty() {
        bail!(
            "pin {}: the update changed files outside `files` ({}); nothing is committed",
            pin.name,
            outside
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if pinned(root, pin)? != tag {
        bail!(
            "pin {}: after the update, {} still does not name {tag}; nothing is committed",
            pin.name,
            pin.read.file.display()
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
            &format!("Pin {} to {tag}", pin.name),
        ],
    )?;
    sh::run("git", &["-C", root_s, "push", "-q"])?;
    println!("{}: pinned to {tag} ({}).", pin.name, &commit[..12]);
    Ok(Some(tag))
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

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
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
            name: "x".into(),
            pinned: pinned.into(),
            upstream: Upstream {
                final_tag: fin.map(String::from),
                pre_tag: None,
            },
            exists,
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
        assert!(check_tag("v1.0.0; rm -rf /").is_err() && check_tag("calc-u-1600-v1.0.0").is_ok());
        assert_eq!(repo_path("products/a/", Path::new("../../vendor/x/")), "vendor/x");
        assert_eq!(repo_path("", Path::new("./Cargo.lock")), "Cargo.lock");
    }
}
