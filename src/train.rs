//! `release train`: several projects that pin each other's releases, released
//! in the order of their pins. A `release-train.yaml` lists the members:
//!
//! ```yaml
//! members:
//!   - { name: cuasm, path: ../Calc-U-Asm }
//!   - { name: sde, path: ../../sharp/common/Sharp-Data-Exchange }
//!   - { name: calc-u-1600, path: products/calc-u-1600 }
//!   - name: site                      # no release of its own: pins only
//!     path: ../Calc-U-Site
//!     release: false
//!     pins: [ ... ]                   # as in release.yaml
//! ```
//!
//! A pin names its upstream by GitHub repository and tag prefix; the member
//! with that `origin` and that `tag_prefix` is the upstream, and goes first.
//! Pins to projects outside the train are left alone. A cycle is an error.
//!
//! A member with `release: false` is never changed: `run` prints the update
//! commands its pins need, for its own publishing procedure.
//!
//! `status` shows each member's version, whether it is released, the commits
//! since its last release and its pins. `run` goes member by member, asking
//! before each: re-pin to the upstreams' newest releases (a released member
//! first starts its next version with `release --next`), then `release --rc`
//! and `release --release`. A released member whose pin files changed since
//! its release (another member re-pinned a library they share) is released
//! too. A version without release notes (one opened for a re-pin) stops the
//! train before `--rc`: what a re-pin fixes is for a person to write.
//! Everything it decides comes from the repositories,
//! so after a failure `run` again continues where it stopped. Before it starts,
//! every member it may release or re-pin must be clean and pushed.
//!
//! `run --pre` is the same on GitHub with pre-releases only: each pin to a
//! member goes to that member's `-pre` (at the commit its tag names now),
//! then a plain `release`; a member pre-released at its HEAD is not cut
//! again. The releases follow by a plain `run`, which never moves a pin on a
//! `-pre` back to an older release.
//!
//! `local` builds the members from their checkouts instead, in the same order:
//! each pin's `local` command with the upstream's path, then `local_build`. No
//! git, no GitHub; `--check` wants every member clean, `--strict` also pushed.

use crate::config::{Config, PinCfg};
use crate::git::{self, Strictness};
use crate::pins;
use crate::sh;
use crate::ui::Ui;
use crate::version::VersionFile;
use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "release-train.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TrainFile {
    /// Names for sets of members, usable wherever a member name is
    /// (`--only`, `--skip`, `--pin-only`).
    #[serde(default)]
    groups: BTreeMap<String, Vec<String>>,
    members: Vec<MemberCfg>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MemberCfg {
    name: String,
    /// Relative to the train file.
    path: PathBuf,
    /// false: no release of its own (a website): its pins only, from here;
    /// `run` shows its re-pins and leaves them to the member's own procedure.
    #[serde(default = "yes")]
    release: bool,
    /// The pins of a member without a release.yaml.
    #[serde(default)]
    pins: Vec<PinCfg>,
}

fn yes() -> bool {
    true
}

/// A member, read from its repository.
struct Member {
    name: String,
    root: PathBuf,
    /// `owner/repo` of its origin (or the URL of an origin elsewhere).
    repo: String,
    tag_prefix: String,
    /// None for a member without a release of its own.
    cfg: Option<Config>,
    pins: Vec<PinCfg>,
}

impl Member {
    fn version(&self) -> Result<Option<String>> {
        match &self.cfg {
            Some(cfg) => Ok(Some(VersionFile::new(&cfg.version)?.read(&self.root)?)),
            None => Ok(None),
        }
    }

    fn tag(&self, version: &str) -> String {
        format!("{}v{version}", self.tag_prefix)
    }

    /// The member's release tags (final and `-pre`) on origin.
    fn remote_tags(&self) -> Result<Vec<String>> {
        let pattern = format!("refs/tags/{}v*", self.tag_prefix);
        let out = sh::capture(
            "git",
            &[
                "-C",
                sh::path_str(&self.root)?,
                "ls-remote",
                "--tags",
                "origin",
                &pattern,
            ],
        )?;
        let mut tags: Vec<String> = out
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(_, r)| {
                r.trim_start_matches("refs/tags/")
                    .trim_end_matches("^{}")
                    .to_string()
            })
            .collect();
        tags.dedup();
        Ok(tags)
    }

    fn last_final(&self, tags: &[String]) -> Option<String> {
        tags.iter()
            .filter(|t| !pins::is_pre(t))
            .filter_map(|t| pins::version_of(t, &self.tag_prefix).map(|v| (v, t.clone())))
            .max()
            .map(|(_, t)| t)
    }

    /// Commits since `tag` that touch the member's directory, leaving out
    /// the ones ReleaseIt makes itself (version bump, release date, reopen):
    /// a version opened by `--next` with nothing in it has none.
    fn commits_since(&self, tag: Option<&str>) -> Result<usize> {
        let root = sh::path_str(&self.root)?;
        let range = tag.map_or("HEAD".to_string(), |t| format!("{t}..HEAD"));
        if let Some(t) = tag {
            self.fetch_tag(t)?;
        }
        // The member's directory and what its pins write (a library vendored
        // beside several products: a re-pin there is work for each of them).
        let mut args: Vec<String> = ["-C", root, "log", "--format=%s", &range, "--", "."].map(String::from).to_vec();
        args.extend(self.pin_files());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let subjects = sh::capture("git", &args)?;
        Ok(subjects
            .lines()
            .filter(|s| !s.is_empty() && !is_bookkeeping(s))
            .count())
    }

    /// The tag may only be on origin.
    fn fetch_tag(&self, tag: &str) -> Result<()> {
        let _ = sh::try_capture(
            "git",
            &["-C", sh::path_str(&self.root)?, "fetch", "-q", "origin", &format!("refs/tags/{tag}:refs/tags/{tag}")],
        );
        Ok(())
    }

    fn pin_files(&self) -> impl Iterator<Item = String> + '_ {
        self.pins.iter().flat_map(|p| p.files.iter().map(|f| f.display().to_string()))
    }

    /// The commit its `-pre` tag of `version` names on origin, if any.
    fn pre_commit(&self, version: &str) -> Result<Option<String>> {
        let tag = format!("refs/tags/{}-pre", self.tag(version));
        let peeled = format!("{tag}^{{}}");
        let out = sh::capture(
            "git",
            &["-C", sh::path_str(&self.root)?, "ls-remote", "origin", &tag, &peeled],
        )?;
        let refs: Vec<(&str, &str)> = out.lines().filter_map(|l| l.split_once('\t')).collect();
        let pick = |name: &str| refs.iter().find(|(_, r)| *r == name).map(|(sha, _)| sha.to_string());
        Ok(pick(&peeled).or_else(|| pick(&tag)))
    }

    /// Whether origin's `-pre` tag of `version` is at HEAD: pre-released as it is.
    fn pre_at_head(&self, version: &str) -> Result<bool> {
        let Some(pre) = self.pre_commit(version)? else {
            return Ok(false);
        };
        let head = sh::capture("git", &["-C", sh::path_str(&self.root)?, "rev-parse", "HEAD"])?;
        Ok(pre.eq_ignore_ascii_case(&head))
    }

    /// Whether what its pins write differs from its release `tag`: outside
    /// its directory (a library vendored beside several products), another
    /// member's re-pin is a re-pin of this one too. Contents, not commits:
    /// on dev branching the tag is on main's squash-merge, not on HEAD's
    /// history.
    fn pins_changed_since(&self, tag: &str) -> Result<bool> {
        if self.pins.is_empty() {
            return Ok(false);
        }
        self.fetch_tag(tag)?;
        let mut args: Vec<String> =
            ["-C", sh::path_str(&self.root)?, "diff", "--name-only", tag, "HEAD", "--"].map(String::from).to_vec();
        args.extend(self.pin_files());
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(!sh::capture("git", &args)?.is_empty())
    }

    /// The release notes of its current version: the CHANGELOG section, as
    /// GitHub gets it. Empty if there is none or it is empty.
    fn notes(&self) -> Result<String> {
        let (Some(cfg), Some(v)) = (&self.cfg, self.version()?) else {
            return Ok(String::new());
        };
        let path = self.root.join(&cfg.changelog.file);
        let text = std::fs::read_to_string(&path).with_context(|| format!("{} not found", path.display()))?;
        crate::changelog::for_audience(&crate::changelog::notes(&text, &v), crate::changelog::Audience::GitHub)
    }
}

/// A commit ReleaseIt makes on its own (`--next`, `--rc`, `--reopen`).
fn is_bookkeeping(subject: &str) -> bool {
    (subject.starts_with("Bump ") && subject.contains("version to "))
        || (subject.starts_with("Set ") && subject.contains(" release date to "))
        || (subject.starts_with("Reopen ") && subject.ends_with(" CHANGELOG entry"))
}

/// `owner/repo` of a GitHub remote URL.
fn repo_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("git@github.com:")
        .or_else(|| url.strip_prefix("https://github.com/"))
        .or_else(|| url.strip_prefix("ssh://git@github.com/"))?;
    Some(
        rest.trim_end_matches('/')
            .trim_end_matches(".git")
            .to_string(),
    )
}

/// The members and the groups (each checked to name members only).
type Groups = BTreeMap<String, Vec<String>>;

fn load(file: &Path) -> Result<Vec<Member>> {
    Ok(load_all(file)?.0)
}

fn load_all(file: &Path) -> Result<(Vec<Member>, Groups)> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let train: TrainFile =
        serde_yaml_ng::from_str(&text).with_context(|| format!("invalid {}", file.display()))?;
    let base = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut members: Vec<Member> = Vec::new();
    for m in train.members {
        if members.iter().any(|x| x.name == m.name) {
            bail!("{}: member `{}` twice", file.display(), m.name);
        }
        let dir = base.join(&m.path);
        let dir_s = sh::path_str(&dir)?;
        let top = sh::capture("git", &["-C", dir_s, "rev-parse", "--show-toplevel"]).with_context(
            || {
                format!(
                    "member {}: {} is not in a git repository",
                    m.name,
                    dir.display()
                )
            },
        )?;
        let has_cfg = dir.join(crate::config::FILE_NAME).is_file();
        let root = if has_cfg {
            std::fs::canonicalize(&dir)?
        } else {
            PathBuf::from(top)
        };
        let url = sh::capture("git", &["-C", dir_s, "remote", "get-url", "origin"])?;
        let repo = repo_of(&url).unwrap_or(url);
        if m.release && !m.pins.is_empty() {
            bail!(
                "member {}: its pins belong into its release.yaml (pins here are for `release: false`)",
                m.name
            );
        }
        let cfg = if m.release {
            Some(Config::load(&root).with_context(|| format!("member {}", m.name))?)
        } else {
            None
        };
        for p in &m.pins {
            p.validate()?;
        }
        let (tag_prefix, pins) = match &cfg {
            Some(c) => (c.tag_prefix.clone(), c.pins.clone()),
            None => (String::new(), m.pins),
        };
        members.push(Member {
            name: m.name,
            root,
            repo,
            tag_prefix,
            cfg,
            pins,
        });
    }
    for (g, names) in &train.groups {
        if members.iter().any(|m| &m.name == g) {
            bail!("{}: group `{g}` has a member's name", file.display());
        }
        for n in names {
            if !members.iter().any(|m| &m.name == n) {
                bail!("{}: group `{g}` names `{n}`, which is no member", file.display());
            }
        }
    }
    Ok((members, train.groups))
}

/// Member and group names as member names; an unknown name is an error.
fn expand(names: &[String], members: &[Member], groups: &Groups, file: &Path) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for n in names {
        if let Some(g) = groups.get(n) {
            out.extend(g.iter().cloned());
        } else if members.iter().any(|m| &m.name == n) {
            out.push(n.clone());
        } else {
            bail!("no member or group `{n}` in {}", file.display());
        }
    }
    Ok(out)
}

/// The index of the member a pin points at, if it is in the train.
fn upstream_of(members: &[Member], pin: &PinCfg) -> Option<usize> {
    members.iter().position(|m| {
        m.cfg.is_some()
            && m.tag_prefix == pin.tag_prefix
            && (m.repo.eq_ignore_ascii_case(&pin.repo)
                || pin.remote.as_deref() == Some(m.repo.as_str()))
    })
}

/// The members in the order of their pins (upstreams first), keeping the
/// file's order among independent ones.
fn order(members: &[Member]) -> Result<Vec<usize>> {
    let deps: Vec<Vec<usize>> = members
        .iter()
        .map(|m| {
            m.pins
                .iter()
                .filter_map(|p| upstream_of(members, p))
                .collect()
        })
        .collect();
    let mut done: Vec<usize> = Vec::new();
    while done.len() < members.len() {
        match (0..members.len())
            .find(|&i| !done.contains(&i) && deps[i].iter().all(|d| done.contains(d)))
        {
            Some(i) => done.push(i),
            None => {
                let left: Vec<&str> = (0..members.len())
                    .filter(|i| !done.contains(i))
                    .map(|i| members[i].name.as_str())
                    .collect();
                bail!("the members' pins form a cycle among: {}", left.join(", "));
            }
        }
    }
    Ok(done)
}

/// `release train status`.
pub fn status(file: &Path) -> Result<()> {
    let members = load(file)?;
    for i in order(&members)? {
        let m = &members[i];
        println!("{}  ({})", m.name, m.root.display());
        if let Some(v) = m.version()? {
            let tags = m.remote_tags()?;
            let tag = m.tag(&v);
            let last = m.last_final(&tags);
            let since = m.commits_since(last.as_deref())?;
            if tags.contains(&tag) {
                println!("  {v}: released ({tag}); {since} commit(s) since");
            } else {
                println!(
                    "  {v}: not released{}; {since} commit(s) since {}",
                    if tags.contains(&format!("{tag}-pre")) {
                        " (pre-release exists)"
                    } else {
                        ""
                    },
                    last.as_deref().unwrap_or("the start")
                );
            }
        } else {
            println!("  no release of its own");
        }
        for p in &m.pins {
            let s = pins::status(&m.root, p)?;
            let flags = s.flags(&p.tag_prefix);
            let up = upstream_of(&members, p).map_or("outside the train".to_string(), |u| {
                format!("member {}", members[u].name)
            });
            println!(
                "  pin {:<10} {:<24} latest {:<24} {}  ({up})",
                p.name,
                s.pinned,
                s.upstream.final_tag.as_deref().unwrap_or("-"),
                if flags.is_empty() {
                    "ok".to_string()
                } else {
                    flags.join(" ")
                }
            );
        }
    }
    Ok(())
}

/// Run this binary on a member: `release -C <root> <args>`.
fn release(m: &Member, args: &[&str], ui: &Ui) -> Result<()> {
    let exe = std::env::current_exe()?;
    let mut all = vec!["-C", sh::path_str(&m.root)?];
    if ui.yes {
        all.push("-y");
    }
    all.extend_from_slice(args);
    sh::run(sh::path_str(&exe)?, &all)
        .with_context(|| format!("member {}: `release {}` failed", m.name, args.join(" ")))
}

/// `--pin-only`: the member's re-pins, committed and pushed on the branch it
/// is on; no release. Not on a released dev branch: that version is closed.
fn pin_member(m: &Member, repins: &[(&PinCfg, String)], ui: &Ui) -> Result<()> {
    if repins.is_empty() {
        println!("{}: nothing to pin (pin only)", m.name);
        return Ok(());
    }
    let plan: Vec<String> = repins.iter().map(|(p, t)| format!("pin {} to {t}", p.name)).collect();
    println!("{}: {} (pin only: no release)", m.name, plan.join("; "));
    let Some(cfg) = &m.cfg else {
        println!("{}: not changed by the train; by hand, in {}:", m.name, m.root.display());
        for (p, t) in repins {
            println!("  {}", p.update.replace("{tag}", t));
        }
        return Ok(());
    };
    if cfg.branching == crate::config::Branching::Dev
        && let Some(v) = m.version()?
        && m.remote_tags()?.contains(&m.tag(&v))
    {
        bail!("member {}: {v} is released; start its next version (release --next) before pinning it", m.name);
    }
    if ui.dry_run {
        return Ok(());
    }
    if !ui.confirm(&format!("Pin {}?", m.name))? {
        bail!("stopped before {}; `release train run --from {}` continues there", m.name, m.name);
    }
    for (p, t) in repins {
        release(m, &["pin", &p.name, t], ui)?;
    }
    Ok(())
}

/// Stop for release notes the member's version lacks: under `--yes` the
/// train ends here; otherwise it waits for them to be written and pushed.
fn wait_for_notes(m: &Member, ui: &Ui) -> Result<()> {
    let v = m.version()?.unwrap_or_default();
    let file = m.cfg.as_ref().map(|c| m.root.join(&c.changelog.file)).unwrap_or_default();
    let resume = format!("`release train run --from {}` continues there", m.name);
    loop {
        if !m.notes()?.is_empty() {
            return Ok(());
        }
        let ask = format!(
            "{}: {v} has no release notes. Say what its re-pins fix in the '## [{v}]' entry of {}, commit and push.",
            m.name,
            file.display()
        );
        if ui.yes {
            bail!("{ask}
Then {resume}.");
        }
        println!("{ask}");
        if !ui.confirm("Written and pushed?")? {
            bail!("stopped for {}'s release notes; {resume}", m.name);
        }
    }
}

/// The members to work on, in train order: from `from` on, `only` (if
/// given) and not `skip`, as member names (groups expanded).
fn select(
    members: &[Member],
    groups: &Groups,
    file: &Path,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
) -> Result<Vec<usize>> {
    let only = expand(only, members, groups, file)?;
    let skip = expand(skip, members, groups, file)?;
    if let Some(f) = from
        && !members.iter().any(|m| m.name == f)
    {
        bail!("no member `{f}` in {}", file.display());
    }
    let ordered = order(members)?;
    let start = from.map_or(0, |f| ordered.iter().position(|&i| members[i].name == f).unwrap_or(0));
    Ok(ordered[start..]
        .iter()
        .copied()
        .filter(|&i| (only.is_empty() || only.contains(&members[i].name)) && !skip.contains(&members[i].name))
        .collect())
}

/// Every problem that keeps the members `picked` from `level`, as one error
/// listing them all. Products in one repository are checked once.
fn check_members(members: &[Member], picked: &[usize], level: Strictness, what: &str) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    let mut problems = Vec::new();
    for &i in picked {
        let m = &members[i];
        let top = sh::capture("git", &["-C", sh::path_str(&m.root)?, "rev-parse", "--show-toplevel"])?;
        if seen.contains(&top) {
            continue;
        }
        seen.push(top.clone());
        for p in git::checkout_problems(Path::new(&top), level)? {
            problems.push(format!("  {}: {p}", m.name));
        }
    }
    if !problems.is_empty() {
        bail!("{what}:\n{}", problems.join("\n"));
    }
    Ok(())
}

/// `release train local`: the members built from their checkouts, upstreams
/// first. A pin's `local` command gets the upstream member's path as
/// `{path}`; pins to projects outside the train have none to get.
pub fn local(
    file: &Path,
    ui: &Ui,
    level: Strictness,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
) -> Result<()> {
    let (members, groups) = load_all(file)?;
    let picked = select(&members, &groups, file, from, only, skip)?;
    if level > Strictness::None {
        let what = if level == Strictness::Pushed { "not clean and pushed" } else { "not clean" };
        check_members(&members, &picked, level, what)?;
        println!("All members {}.", if level == Strictness::Pushed { "clean and pushed" } else { "clean" });
    }
    let mut built = Vec::new();
    for &i in &picked {
        let m = &members[i];
        let mut steps = Vec::new();
        for p in &m.pins {
            if let (Some(cmd), Some(u)) = (&p.local, upstream_of(&members, p)) {
                steps.push(cmd.replace("{path}", &sh::quote(sh::path_str(&members[u].root)?)));
            }
        }
        if let Some(cfg) = &m.cfg {
            steps.extend(cfg.local_build.iter().cloned());
        }
        if steps.is_empty() {
            println!("— {}: nothing to build locally", m.name);
            continue;
        }
        println!("\n=== {} ===", m.name);
        for s in &steps {
            if ui.dry_run {
                println!("[dry-run] in {}: {s}", m.root.display());
            } else {
                println!("$ {s}");
                sh::run_shell_in(&m.root, s).with_context(|| format!("member {}", m.name))?;
            }
        }
        built.push(i);
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was built.");
        return Ok(());
    }
    println!("\nBuilt locally:");
    for i in built {
        let m = &members[i];
        let root = sh::path_str(&m.root)?;
        let head = sh::capture("git", &["-C", root, "rev-parse", "HEAD"])?;
        let dirty = !sh::capture("git", &["-C", root, "status", "--porcelain"])?.is_empty();
        println!("  {:<14} {} {}", m.name, git::short(&head), if dirty { "dirty" } else { "clean" });
    }
    Ok(())
}

/// The tag a pin to the member `u` is to name. `cut`: what the run released
/// (or pre-released) so far. With `pre`, an upstream whose version is not
/// released but has a pre-release (cut before, e.g. ahead of `--from`) is
/// pinned at that `-pre`. Otherwise its newest final release; the normal run
/// refuses to go back from a pin to a `-pre` that has no release to that
/// older release.
fn target(
    members: &[Member],
    m: &Member,
    p: &PinCfg,
    u: usize,
    cut: &BTreeMap<usize, String>,
    pre: bool,
) -> Result<Option<String>> {
    if let Some(t) = cut.get(&u) {
        return Ok(Some(t.clone()));
    }
    let up = &members[u];
    if pre
        && let Some(v) = up.version()?
        && !up.remote_tags()?.contains(&up.tag(&v))
        && up.pre_commit(&v)?.is_some()
    {
        return Ok(Some(format!("{}-pre", up.tag(&v))));
    }
    let fin = pins::upstream(p)?.final_tag;
    if !pre {
        let have = pins::pinned(&m.root, p)?;
        let have_v = pins::version_of(&have, &p.tag_prefix);
        let fin_v = fin.as_deref().and_then(|f| pins::version_of(f, &p.tag_prefix));
        if pins::is_pre(&have) && have_v.is_some() && (fin_v.is_none() || fin_v < have_v) {
            bail!(
                "member {}: pin {} is on {have}, which has no release; release {} in the train first",
                m.name,
                p.name,
                up.name
            );
        }
    }
    Ok(fin)
}

/// `release train run`; with `pre`, pre-releases only (`release train run --pre`).
pub fn run(
    file: &Path,
    ui: &Ui,
    pre: bool,
    from: Option<&str>,
    only: &[String],
    skip: &[String],
    pin_only: &[String],
) -> Result<()> {
    let (members, groups) = load_all(file)?;
    let picked = select(&members, &groups, file, from, only, skip)?;
    let only = &expand(only, &members, &groups, file)?;
    let skip = &expand(skip, &members, &groups, file)?;
    let pin_only = &expand(pin_only, &members, &groups, file)?;
    // Pre-flight: what the train may commit, push or release is clean and
    // pushed, before it changes anything.
    let releasing: Vec<usize> = picked.iter().copied().filter(|&i| members[i].cfg.is_some()).collect();
    check_members(&members, &releasing, Strictness::Pushed, "the train does not start; not clean and pushed")?;
    let ordered = order(&members)?;
    let start = from.map_or(0, |f| {
        ordered
            .iter()
            .position(|&i| members[i].name == f)
            .unwrap_or(0)
    });
    // The tag each member released (with `pre`: pre-released) in this run
    // (under --dry-run: would release).
    let mut released: BTreeMap<usize, String> = BTreeMap::new();
    // Under --dry-run, the members that would be cut: their tags do not move yet.
    let mut dry_cut: Vec<usize> = Vec::new();
    let mut next_candidates = Vec::new();
    for &i in &ordered[start..] {
        let m = &members[i];
        if (!only.is_empty() && !only.contains(&m.name)) || skip.contains(&m.name) {
            println!("— {}: left out", m.name);
            continue;
        }
        if pre && m.cfg.is_none() {
            // It publishes by its own procedure (a website): never onto pre-releases.
            println!("— {}: no release of its own, left out of a pre-release train", m.name);
            continue;
        }
        println!("\n=== {} ===", m.name);
        // What to pin: the upstreams in the train, at their newest release
        // (with `pre`: pre-release). A `-pre` moves when it is re-cut: the pin
        // must name its commit of now, not only its name.
        let mut repins = Vec::new();
        for p in &m.pins {
            let Some(u) = upstream_of(&members, p) else {
                continue;
            };
            if let Some(t) = target(&members, m, p, u, &released, pre)? {
                let stale = if pre && pins::is_pre(&t) {
                    dry_cut.contains(&u) || !pins::is_current(&m.root, p, &t)?
                } else {
                    pins::pinned(&m.root, p)? != t
                };
                if stale {
                    repins.push((p, t));
                }
            }
        }
        if pin_only.contains(&m.name) {
            pin_member(m, &repins, ui)?;
            continue;
        }
        let version = m.version()?;
        let tags = if m.cfg.is_some() {
            m.remote_tags()?
        } else {
            Vec::new()
        };
        let is_released = version.as_ref().is_some_and(|v| tags.contains(&m.tag(v)));
        // Unreleased, but nothing in it since the last release: an empty
        // version `--next` opened (a -pre of it does not count as work).
        let has_work =
            m.cfg.is_some() && !is_released && m.commits_since(m.last_final(&tags).as_deref())? > 0;
        // Released, but what its pins write changed since: another member
        // re-pinned a library they share (vendored beside both products).
        let repinned_by_another = match (&version, is_released) {
            (Some(v), true) => m.pins_changed_since(&m.tag(v))?,
            _ => false,
        };
        // With `pre`: already pre-released as it is (a run that stopped later).
        let pre_current = pre
            && repins.is_empty()
            && !is_released
            && match &version {
                Some(v) => m.pre_at_head(v)?,
                None => false,
            };
        if pre_current {
            let tag = format!("{}-pre", m.tag(version.as_deref().unwrap_or_default()));
            println!("{}: nothing to do (pre-released at HEAD as {tag})", m.name);
            released.insert(i, tag);
            continue;
        }
        if repins.is_empty() && !has_work && !repinned_by_another {
            let why = if is_released {
                " (released, its pins current)"
            } else if m.cfg.is_some() {
                " (no changes since its last release)"
            } else {
                ""
            };
            println!("{}: nothing to do{why}", m.name);
            continue;
        }
        let mut plan = Vec::new();
        if is_released {
            plan.push("start its next version (release --next)".to_string());
        }
        plan.extend(repins.iter().map(|(p, t)| format!("pin {} to {t}", p.name)));
        if repinned_by_another && repins.is_empty() {
            plan.push("(its pins changed since its release)".to_string());
        }
        if m.cfg.is_some() {
            plan.push(if pre { "release (pre-release)" } else { "release --rc, then release --release" }.to_string());
        }
        println!("{}: {}", m.name, plan.join("; "));
        // A new version opened for a re-pin has no release notes: what the
        // re-pin fixes is for a person to write, not the train.
        let notes_missing = m.cfg.is_some() && (is_released || m.notes()?.is_empty());
        if notes_missing {
            println!(
                "{}: warning: {} has no release notes yet; the train stops for them before `release{}`",
                m.name,
                if is_released { "the next version".to_string() } else { version.clone().unwrap_or_default() },
                if pre { "" } else { " --rc" }
            );
        }
        if m.cfg.is_none() {
            // Without a release of its own (a website) the member's publishing
            // is its own procedure: the train names the re-pins, never runs them.
            println!("{}: not changed by the train; by hand, in {}:", m.name, m.root.display());
            for (p, t) in &repins {
                println!("  {}", p.update.replace("{tag}", t));
            }
            continue;
        }
        if ui.dry_run {
            if let Some(v) = &version {
                let tag = if is_released { format!("{}v<next of {v}>", m.tag_prefix) } else { m.tag(v) };
                released.insert(i, if pre { format!("{tag}-pre") } else { tag });
                dry_cut.push(i);
            }
            continue;
        }
        if !ui.confirm(&format!("Go on with {}?", m.name))? {
            bail!(
                "stopped before {}; `release train run{} --from {}` continues there",
                m.name,
                if pre { " --pre" } else { "" },
                m.name
            );
        }
        if is_released {
            release(m, &["--next"], ui)?;
        }
        for (p, t) in &repins {
            release(m, &["pin", &p.name, t], ui)?;
        }
        if notes_missing {
            wait_for_notes(m, ui)?;
        }
        let v = m.version()?.unwrap_or_default();
        if pre {
            // A re-pin that found its -pre unmoved commits nothing: then a
            // pre-release at HEAD is still the one to keep.
            if m.pre_at_head(&v)? {
                println!("{}: pre-released at HEAD already", m.name);
            } else {
                release(m, &[], ui)?;
            }
            released.insert(i, format!("{}-pre", m.tag(&v)));
            continue;
        }
        release(m, &["--rc"], ui)?;
        release(m, &["--release"], ui)?;
        released.insert(i, m.tag(&v));
        if m.cfg
            .as_ref()
            .is_some_and(|c| c.branching == crate::config::Branching::Dev)
        {
            next_candidates.push(i);
        }
    }
    if ui.dry_run {
        println!("\n[dry-run] nothing was changed.");
        return Ok(());
    }
    let list: Vec<&str> = released.values().map(String::as_str).collect();
    println!(
        "\nTrain done. {}: {}",
        if pre { "Pre-released" } else { "Released" },
        if list.is_empty() {
            "nothing".to_string()
        } else {
            list.join(", ")
        }
    );
    for i in next_candidates {
        let m = &members[i];
        // Starting a new version is its own decision: --yes answers the
        // releases' questions, not this one.
        if ui.yes {
            println!("Not started under --yes: release -C {} --next", m.root.display());
            continue;
        }
        if ui.confirm(&format!(
            "Start {}'s next version (release --next)?",
            m.name
        ))? {
            release(m, &["--next"], ui)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_urls() {
        assert_eq!(
            repo_of("git@github.com:tinue/Calc-U-Asm.git").as_deref(),
            Some("tinue/Calc-U-Asm")
        );
        assert_eq!(
            repo_of("https://github.com/tinue/Calc-U").as_deref(),
            Some("tinue/Calc-U")
        );
        assert_eq!(repo_of("/tmp/origin.git"), None);
    }
}
