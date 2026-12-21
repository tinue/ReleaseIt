//! `release.yaml` — one per project: at the repository root, or in a product
//! directory of a repository that holds several products (`release -C <dir>`).

use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

pub const FILE_NAME: &str = "release.yaml";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Product name, used in release titles and DMG names.
    pub name: String,
    #[serde(default = "default_main_branch")]
    pub main_branch: String,
    /// Prefix of every tag of this project, for a repository with several
    /// products ("calc-u-59-" gives "calc-u-59-v3.0.0" and
    /// "calc-u-59-v3.0.0-pre"). Empty: "vX.Y.Z".
    #[serde(default)]
    pub tag_prefix: String,
    /// How releases relate to branches; see `Branching`.
    #[serde(default)]
    pub branching: Branching,
    /// With `branching: trunk`: branches besides main a release may run from
    /// (patches of an older version), as patterns where `*` matches any run
    /// of characters, e.g. "calc-u-59/*.x".
    #[serde(default)]
    pub maintenance_branches: Vec<String>,
    pub version: VersionCfg,
    #[serde(default)]
    pub changelog: ChangelogCfg,
    #[serde(default)]
    pub next: NextCfg,
    /// Shell commands run before a pre-release and in --build-only
    /// (e.g. clippy/build/test). Any failure aborts.
    #[serde(default)]
    pub checks: Vec<String>,
    #[serde(default)]
    pub release: ReleaseCfg,
    /// Build steps; their assets are merged into one GitHub pre-release.
    #[serde(default)]
    pub build: Vec<BuildStep>,
    pub appstore: Option<AppStoreCfg>,
    /// Developer ID certificates CI signs with; read by `renew-certs`.
    pub certs: Option<CertsCfg>,
    /// Releases of other projects this one is built against; see `pins.rs`.
    #[serde(default)]
    pub pins: Vec<PinCfg>,
    /// The release train this project is a member of: its release-train.yaml,
    /// relative to this file. Not needed below the train file's directory.
    pub train: Option<PathBuf>,
    /// Shell commands `--local` runs in the project root after
    /// its pins' `local` commands: the project built against its upstreams'
    /// checkouts. They write only git-ignored files.
    #[serde(default)]
    pub local_build: Vec<String>,
}

/// One release of another project this one pins (a git tag in a dependency
/// line, a release tag and digests in an install script, a vendored library).
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct PinCfg {
    /// The name `release pin <name>` takes.
    pub name: String,
    /// The upstream's GitHub repository, `owner/repo`: its releases.
    pub repo: String,
    /// The upstream's tag prefix (its `tag_prefix`), for a repository with
    /// several products.
    #[serde(default)]
    pub tag_prefix: String,
    /// The upstream's git URL for its tags' commits (default
    /// `https://github.com/<repo>.git`).
    pub remote: Option<String>,
    /// What the pin names.
    #[serde(default)]
    pub by: PinBy,
    /// Where the pinned tag is written.
    pub read: PinRead,
    /// Shell command that re-pins to `{tag}` (commit `{commit}`, in the
    /// upstream's own object format; its release is under the tag `{from}`
    /// now) and verifies the result, run from the project root. Exits
    /// non-zero on any mismatch.
    pub update: String,
    /// The files and directories `update` may change; committed as
    /// "Pin <name> to <tag>".
    pub files: Vec<PathBuf>,
    /// Shell command `--local` runs from the project root to
    /// point the project at the upstream's checkout, `{path}` (its absolute
    /// path), instead of the pinned release. It writes only git-ignored
    /// files: the pin itself is never changed.
    pub local: Option<String>,
}

/// What a pin names.
#[derive(Debug, Deserialize, Clone, Copy, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum PinBy {
    /// A tag: its release is another pin than its pre-release.
    #[default]
    Tag,
    /// A build: the commit it was made from and, if it uses any, its assets'
    /// SHA-256. The tag is a label, the final one from the start. The release
    /// of a pre-release is the same build: the pin stays as it is.
    Build,
}

#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct PinRead {
    pub file: PathBuf,
    /// Capture group 1 is the pinned tag.
    pub regex: String,
    /// Capture group 1 is the pinned commit (40 or 64 hex digits): with it a
    /// pin to a `-pre` tag, which moves when it is re-cut, is known to be
    /// current or not. In `commit_file`, default `file`.
    pub commit: Option<String>,
    pub commit_file: Option<PathBuf>,
    /// `by: build`: capture group 1 of every match is the SHA-256 of an asset
    /// the pin uses. In `assets_file`, default `file`.
    pub assets: Option<String>,
    pub assets_file: Option<PathBuf>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CertsCfg {
    /// Apple team ID; the certificate subject's OU must match.
    pub team_id: String,
    /// Refuse (and `renew-certs status` flags) certificates expiring within
    /// this many days.
    #[serde(default = "default_min_days")]
    pub min_days: i64,
    #[serde(default)]
    pub secrets: CertSecrets,
}

/// Names of the repo secrets the CI workflow imports the certificates from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CertSecrets {
    pub application: String,
    pub installer: String,
    pub password: String,
}

impl Default for CertSecrets {
    fn default() -> Self {
        Self {
            application: "APPLE_CERT_APPLICATION_P12_BASE64".into(),
            installer: "APPLE_CERT_INSTALLER_P12_BASE64".into(),
            password: "APPLE_CERT_P12_PASSWORD".into(),
        }
    }
}

fn default_min_days() -> i64 {
    30
}

fn default_main_branch() -> String {
    "main".into()
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Branching {
    /// Releases run on a dev branch ("dev-X.Y.Z"); `--release` squash-merges
    /// it into main; `--next` cuts the next dev branch.
    #[default]
    Dev,
    /// Releases run on main (or a maintenance branch); `--release` tags the
    /// pre-release's commit without a merge; `--next` bumps the version on
    /// the branch it runs on. For a repository whose products release from
    /// one main.
    Trunk,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionCfg {
    pub preset: Preset,
    /// File holding the version; defaults per preset (Cargo.toml, CMakeLists.txt).
    pub file: Option<PathBuf>,
    /// For `preset: regex`: capture group 1 is the version, used for reading
    /// and for the --next bump.
    pub regex: Option<String>,
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    Xcode,
    Cargo,
    Cmake,
    Regex,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ChangelogCfg {
    pub file: PathBuf,
    /// Header suffix of a version still being worked on:
    /// "## [X.Y.Z] - <wip_marker>". A bare "## [X.Y.Z]" counts as open too.
    pub wip_marker: String,
    /// Where --next inserts the new version's section.
    pub insert_next: InsertNext,
    /// Repository URL for keep-a-changelog compare links
    /// ("[Unreleased]: <url>/compare/vX...HEAD"); only with after-unreleased.
    pub compare_links: Option<String>,
}

impl Default for ChangelogCfg {
    fn default() -> Self {
        Self {
            file: "CHANGELOG.md".into(),
            wip_marker: "work in progress".into(),
            insert_next: InsertNext::Top,
            compare_links: None,
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum InsertNext {
    /// Right after the first line (the "# Changelog" title).
    Top,
    /// Right after a "## [Unreleased]" line.
    AfterUnreleased,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct NextCfg {
    pub bump: Bump,
    /// Branch name template; `{version}` is replaced.
    pub branch: String,
    /// Shell commands run after the version file is bumped (e.g. `cargo check`
    /// to refresh Cargo.lock).
    pub after_bump: Vec<String>,
    /// Extra files to commit with the bump (e.g. Cargo.lock).
    pub extra_files: Vec<PathBuf>,
}

impl Default for NextCfg {
    fn default() -> Self {
        Self {
            bump: Bump::Minor,
            branch: "dev-{version}".into(),
            after_bump: vec![],
            extra_files: vec![],
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Bump {
    Major,
    Minor,
    Patch,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ReleaseCfg {
    /// Whether a release is published on GitHub or is only its tag.
    pub publish: Publish,
    /// Release title template; `{name}` and `{version}` are replaced.
    /// Pre-releases append " (pre-release)".
    pub title: String,
    /// Appended (after a blank line) to every GitHub release's notes, but not
    /// to the squash-merge commit message — it's about how to run the
    /// release, not what changed in it.
    pub notes_suffix: String,
    /// Appended to the squash-merge commit message (e.g. "[skip ci]").
    pub commit_trailer: String,
    /// Extra assets built from the working tree at pre-release time.
    pub extra_assets: Vec<ExtraAsset>,
    /// Shell commands run after a successful `release`, `--rc` or `--release`
    /// (e.g. installing the built app). A failure can't undo the release.
    pub post_release: Vec<String>,
    /// Mark the promoted release as GitHub's "Latest". False in a repository
    /// with several products, so "latest" never points at the wrong one.
    pub latest: bool,
    /// What a `release` or `--rc` installs on this Mac once it is published.
    pub install: InstallCfg,
}

impl Default for ReleaseCfg {
    fn default() -> Self {
        Self {
            publish: Publish::Github,
            title: "{name} {version}".into(),
            notes_suffix: String::new(),
            commit_trailer: String::new(),
            extra_assets: vec![],
            post_release: vec![],
            latest: true,
            install: InstallCfg::default(),
        }
    }
}

#[derive(Debug, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Publish {
    /// A GitHub release with notes and assets.
    Github,
    /// Nothing: the tag on origin is the release. For a project installed
    /// from its source.
    None,
}

/// Installing the published build on the Mac that ran the release, from the
/// very assets a download would give: the .app of every .dmg asset, every
/// .vsix asset into VS Code, and the binaries listed here.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct InstallCfg {
    /// Install the .app of each .dmg asset into `apps_dir`.
    pub apps: bool,
    pub apps_dir: PathBuf,
    /// Install each .vsix asset into VS Code (`code --install-extension`).
    pub extensions: bool,
    /// Command-line binaries to install into `bin_dir`.
    pub binaries: Vec<BinaryInstall>,
    /// A leading "~/" is the home directory.
    pub bin_dir: PathBuf,
}

impl Default for InstallCfg {
    fn default() -> Self {
        Self {
            apps: true,
            apps_dir: "/Applications".into(),
            extensions: true,
            binaries: vec![],
            bin_dir: "~/.local/bin".into(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BinaryInstall {
    /// Asset name; `*` matches any run of characters. Must match exactly one.
    pub asset: String,
    /// The binary's path inside the asset when that is a .tar.gz, .tgz, .tar
    /// or .zip archive; without it the asset itself is the binary.
    pub path: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtraAsset {
    /// Directory to zip.
    pub zip: PathBuf,
    /// Asset file name.
    #[serde(rename = "as")]
    pub name: String,
}

fn default_reruns() -> u32 {
    2
}

/// The CI steps that run the project's own code: a failure there fails the
/// same way again, so it is never re-run.
pub(crate) fn default_no_rerun_steps() -> Vec<String> {
    ["build*", "test*", "*test", "*tests"].map(String::from).to_vec()
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case", deny_unknown_fields)]
pub enum BuildStep {
    /// Local shell commands, then collect the files matching `assets`.
    Commands {
        run: Vec<String>,
        #[serde(default)]
        assets: Vec<String>,
    },
    /// Gone: a workflow GitHub started on the -pre tag's push, publishing by
    /// itself. It still loads, so that everything but a build works on such a
    /// project; a build refuses it (`Config::unbuildable`).
    GithubTagPush {
        workflow: String,
        reruns: Option<u32>,
        no_rerun_steps: Option<Vec<String>>,
    },
    /// CI workflow started via workflow_dispatch against the -pre tag; its
    /// artifacts are downloaded, renamed and uploaded by this tool.
    GithubDispatch {
        workflow: String,
        artifacts: Vec<ArtifactMap>,
        /// How often the run's failed jobs are re-run before the build
        /// fails: most CI failures are a download that failed for a moment.
        #[serde(default = "default_reruns")]
        reruns: u32,
        /// Glob patterns (case ignored) of the step names whose failure is
        /// the project's own (build, tests): such a run is not re-run.
        #[serde(default = "default_no_rerun_steps")]
        no_rerun_steps: Vec<String>,
    },
    /// Local Xcode archive → Developer ID export → DMG → notarize + staple.
    XcodeDmg(XcodeDmg),
}

/// A CI step, `github-dispatch`.
#[derive(Debug, Clone, Copy)]
pub struct CiStep<'a> {
    pub workflow: &'a str,
    pub reruns: u32,
    pub no_rerun_steps: &'a [String],
    /// The artifacts this tool collects.
    pub artifacts: &'a [ArtifactMap],
}

impl BuildStep {
    /// The step's CI workflow, or `None` for a local step.
    pub fn ci(&self) -> Option<CiStep<'_>> {
        match self {
            BuildStep::GithubDispatch { workflow, artifacts, reruns, no_rerun_steps } => Some(CiStep {
                workflow,
                reruns: *reruns,
                no_rerun_steps,
                artifacts,
            }),
            BuildStep::Commands { .. } | BuildStep::XcodeDmg(_) | BuildStep::GithubTagPush { .. } => None,
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArtifactMap {
    /// Artifact name as uploaded by the workflow.
    pub artifact: String,
    /// Glob, relative to the downloaded artifact directory; must match exactly one file.
    pub file: String,
    /// Asset file name; default: the file's own.
    #[serde(rename = "as")]
    pub name: Option<String>,
    /// chmod +x before upload (GitHub doesn't preserve it on download anyway,
    /// see release.notes_suffix).
    #[serde(default)]
    pub executable: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct XcodeDmg {
    pub project: PathBuf,
    pub scheme: String,
    /// .app name without extension; defaults to the scheme.
    pub app_name: Option<String>,
    pub export_options: PathBuf,
    #[serde(default = "default_build_dir")]
    pub build_dir: PathBuf,
    /// Keychain profile stored with `xcrun notarytool store-credentials`.
    /// The NOTARYTOOL_PROFILE environment variable overrides it.
    #[serde(default = "default_notary_profile")]
    pub notary_profile: String,
}

fn default_build_dir() -> PathBuf {
    "build/release".into()
}

fn default_notary_profile() -> String {
    "notarytool".into()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppStoreCfg {
    /// Worktree of the orphan branch holding App Store metadata.
    #[serde(default = "default_appstore_worktree")]
    pub worktree: PathBuf,
    pub bundle_id: String,
    /// Xcode project for the iOS build; defaults to the xcode-dmg step's.
    pub project: Option<PathBuf>,
    /// Scheme for the iOS build; defaults to the xcode-dmg step's.
    pub scheme: Option<String>,
    pub export_options: PathBuf,
    #[serde(default = "default_ios_build_dir")]
    pub build_dir: PathBuf,
    #[serde(default = "default_screenshot_max_age")]
    pub screenshot_max_age_days: u64,
    #[serde(default = "default_locale")]
    pub locale: String,
    /// Words that must not appear in the App Store notes (case-insensitive,
    /// whole words), e.g. other platforms a reviewer would object to. A line
    /// that should only go to GitHub carries `<!-- appstore: skip -->`.
    #[serde(default)]
    pub notes_forbidden: Vec<String>,
}

fn default_appstore_worktree() -> PathBuf {
    "appstore".into()
}

fn default_ios_build_dir() -> PathBuf {
    "build/release-ios".into()
}

fn default_screenshot_max_age() -> u64 {
    60
}

fn default_locale() -> String {
    "en-US".into()
}

impl PinCfg {
    pub fn validate(&self) -> Result<()> {
        self.check_regex("regex", &self.read.regex, "the tag")?;
        if let Some(c) = &self.read.commit {
            self.check_regex("commit", c, "the commit")?;
        } else if self.read.commit_file.is_some() {
            anyhow::bail!("pins: {}: read.commit_file without read.commit", self.name);
        } else if self.by == PinBy::Build {
            anyhow::bail!("pins: {}: `by: build` needs read.commit", self.name);
        }
        if let Some(a) = &self.read.assets {
            self.check_regex("assets", a, "the SHA-256")?;
            if self.by != PinBy::Build {
                anyhow::bail!("pins: {}: read.assets needs `by: build`", self.name);
            }
        } else if self.read.assets_file.is_some() {
            anyhow::bail!("pins: {}: read.assets_file without read.assets", self.name);
        }
        if self.files.is_empty() {
            anyhow::bail!("pins: {}: files lists nothing for the re-pin to commit", self.name);
        }
        Ok(())
    }

    /// `read.<key>` is a regular expression whose capture group 1 gives `what`.
    fn check_regex(&self, key: &str, regex: &str, what: &str) -> Result<()> {
        let re = regex::Regex::new(regex)
            .with_context(|| format!("pins: {}: read.{key} is not a regular expression", self.name))?;
        if re.captures_len() < 2 {
            anyhow::bail!("pins: {}: read.{key} needs a capture group for {what}", self.name);
        }
        Ok(())
    }

    /// The upstream's git URL.
    pub fn remote(&self) -> String {
        self.remote.clone().unwrap_or_else(|| format!("https://github.com/{}.git", self.repo))
    }
}

impl Config {
    /// Whether releases are GitHub releases, not only tags.
    pub fn publishes(&self) -> bool {
        self.release.publish == Publish::Github
    }

    pub fn load(root: &Path) -> Result<Config> {
        let path = root.join(FILE_NAME);
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("invalid {}", path.display()))
    }

    pub fn parse(text: &str) -> Result<Config> {
        let cfg: Config = serde_yaml_ng::from_str(text)?;
        cfg.validate()?;
        Ok(cfg)
    }

    fn validate(&self) -> Result<()> {
        if !self.publishes() {
            let needs_release = [
                ("build", !self.build.is_empty()),
                ("release.extra_assets", !self.release.extra_assets.is_empty()),
                ("appstore", self.appstore.is_some()),
            ];
            if let Some((key, _)) = needs_release.iter().find(|(_, set)| *set) {
                anyhow::bail!("release.publish: none makes no GitHub release, which {key} needs");
            }
        }
        if self.version.preset == Preset::Regex && self.version.regex.is_none() {
            anyhow::bail!("version.preset: regex needs version.regex");
        }
        if matches!(self.version.preset, Preset::Xcode | Preset::Regex) && self.version.file.is_none()
        {
            anyhow::bail!("version.file is required for this preset");
        }
        for p in &self.pins {
            p.validate()?;
        }
        if self.changelog.compare_links.is_some()
            && self.changelog.insert_next != InsertNext::AfterUnreleased
        {
            anyhow::bail!("changelog.compare_links needs insert_next: after-unreleased");
        }
        Ok(())
    }

    /// Why the project cannot be built, if a build step is of a kind that is
    /// gone.
    pub fn unbuildable(&self) -> Option<String> {
        self.build.iter().find_map(|s| match s {
            BuildStep::GithubTagPush { workflow, .. } => Some(format!(
                "release.yaml: `kind: github-tag-push` is gone, GitHub starts no build by itself any more. \
                 Make {workflow} a workflow_dispatch workflow without a publish job, and the step \
                 `kind: github-dispatch` with its `artifacts`"
            )),
            _ => None,
        })
    }

    /// Whether a release may run from `branch` under `branching: trunk`.
    pub fn is_trunk_release_branch(&self, branch: &str) -> bool {
        branch == self.main_branch || self.maintenance_branches.iter().any(|p| glob_match(p, branch))
    }

    /// Whether releases are made from `branch` under `branching`: a dev branch
    /// (not main), or under trunk main or a maintenance branch.
    pub fn releases_from(&self, branch: &str) -> bool {
        match self.branching {
            Branching::Dev => branch != self.main_branch,
            Branching::Trunk => self.is_trunk_release_branch(branch),
        }
    }

    pub fn title(&self, version: &str) -> String {
        self.release
            .title
            .replace("{name}", &self.name)
            .replace("{version}", version)
    }

    pub fn xcode_dmg(&self) -> Option<&XcodeDmg> {
        self.build.iter().find_map(|s| match s {
            BuildStep::XcodeDmg(x) => Some(x),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_config_gets_defaults() {
        let cfg = Config::parse("name: X\nversion:\n  preset: cargo\n").unwrap();
        assert_eq!(cfg.main_branch, "main");
        assert_eq!(cfg.changelog.wip_marker, "work in progress");
        assert_eq!(cfg.next.bump, Bump::Minor);
        assert_eq!(cfg.title("1.0.0"), "X 1.0.0");
        assert!(cfg.build.is_empty());
    }

    #[test]
    fn build_steps_parse() {
        let cfg = Config::parse(
            r#"
name: X
version: { preset: xcode, file: X.xcodeproj/project.pbxproj }
build:
  - kind: xcode-dmg
    project: X.xcodeproj
    scheme: X
    export_options: bin/ExportOptions.plist
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: a, file: "*.AppImage", as: X.AppImage, executable: true }
"#,
        )
        .unwrap();
        assert_eq!(cfg.build.len(), 2);
        assert_eq!(cfg.xcode_dmg().unwrap().notary_profile, "notarytool");
    }

    #[test]
    fn a_pin_by_build_needs_its_commit() {
        let parse = |by: &str, read: &str| {
            Config::parse(&format!(
                "name: X\nversion: {{ preset: cargo }}\npins:\n  - {{ name: up, repo: me/up, {by} read: {{ file: f, regex: '(a)'{read} }}, update: u, files: [f] }}\n"
            ))
        };
        assert!(parse("", "").unwrap().pins[0].by == PinBy::Tag);
        assert!(parse("by: build,", ", commit: '(c)', assets: '(d)', assets_file: g").unwrap().pins[0].by == PinBy::Build);
        for (by, read, says) in [
            ("by: build,", "", "needs read.commit"),
            ("by: build,", ", commit: '(c)', assets: d", "needs a capture group for the SHA-256"),
            ("by: build,", ", commit: '(c)', assets_file: g", "read.assets_file without read.assets"),
            ("", ", commit: '(c)', assets: '(d)'", "read.assets needs `by: build`"),
        ] {
            assert!(parse(by, read).unwrap_err().to_string().contains(says), "{says}");
        }
    }

    #[test]
    fn a_tag_push_step_loads_but_does_not_build() {
        let yaml = "name: X\nversion: { preset: cargo }\nbuild:\n  - { kind: github-tag-push, workflow: r.yml, reruns: 1 }\n";
        let cfg = Config::parse(yaml).unwrap();
        assert!(cfg.unbuildable().unwrap().contains("github-dispatch") && cfg.build[0].ci().is_none());
        assert!(Config::parse("name: X\nversion: { preset: cargo }\n").unwrap().unbuildable().is_none());
    }

    #[test]
    fn certs_section() {
        let cfg = Config::parse("name: X\nversion: { preset: cargo }\ncerts: { team_id: T }\n").unwrap();
        let certs = cfg.certs.unwrap();
        assert_eq!(certs.min_days, 30);
        assert_eq!(certs.secrets.installer, "APPLE_CERT_INSTALLER_P12_BASE64");
        assert!(Config::parse("name: X\nversion: { preset: cargo }\ncerts: { team_id: T, repos: [] }\n").is_err());
    }

    #[test]
    fn unknown_keys_are_rejected() {
        assert!(Config::parse("name: X\nversion: { preset: cargo }\nbogus: 1\n").is_err());
    }

    #[test]
    fn examples_parse() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
        let mut n = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let path = e.unwrap().path();
            let text = std::fs::read_to_string(&path).unwrap();
            Config::parse(&text).unwrap_or_else(|err| panic!("{}: {err:#}", path.display()));
            n += 1;
        }
        assert!(n >= 4);
    }

    #[test]
    fn unpublished_releases_have_no_assets() {
        let base = "name: X\nversion: { preset: cargo }\n";
        assert!(Config::parse(base).unwrap().publishes());
        assert!(!Config::parse(&format!("{base}release: {{ publish: none }}\n")).unwrap().publishes());
        for (extra, key) in [
            ("release: { publish: none }\nbuild: [{ kind: commands, run: [make] }]\n", "build"),
            ("release: { publish: none, extra_assets: [{ zip: a/, as: a.zip }] }\n", "extra_assets"),
            ("release: { publish: none }\nappstore: { bundle_id: x, export_options: y }\n", "appstore"),
        ] {
            let err = Config::parse(&format!("{base}{extra}")).unwrap_err().to_string();
            assert!(err.contains(key), "{err}");
        }
    }

    #[test]
    fn regex_preset_needs_regex() {
        assert!(Config::parse("name: X\nversion: { preset: regex, file: f }\n").is_err());
    }
}

/// `pattern` matches `text`, where `*` stands for any run of characters.
pub fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for mid in &parts[1..parts.len() - 1] {
        match rest.find(mid) {
            Some(i) => rest = &rest[i + mid.len()..],
            None => return false,
        }
    }
    true
}

#[cfg(test)]
mod branch_tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("calc-u-59/*.x", "calc-u-59/2.4.x"));
        assert!(!glob_match("calc-u-59/*.x", "calc-u-1600/1.0.x"));
        assert!(glob_match("main", "main"));
        assert!(!glob_match("main", "mainline"));
        assert!(glob_match("a*b*c", "aXbYc"));
        assert!(!glob_match("a*b*c", "aXc"));
    }

    #[test]
    fn several_products_keys() {
        let c = Config::parse(
            "name: P\ntag_prefix: p-\nbranching: trunk\nmaintenance_branches: [\"p/*.x\"]\nversion: { preset: cargo }\nrelease: { latest: false }\n",
        )
        .unwrap();
        assert_eq!(c.tag_prefix, "p-");
        assert_eq!(c.branching, Branching::Trunk);
        assert!(!c.release.latest);
        assert!(c.is_trunk_release_branch("main") && c.is_trunk_release_branch("p/1.2.x"));
        assert!(!c.is_trunk_release_branch("feature"));
        let d = Config::parse("name: P\nversion: { preset: cargo }\n").unwrap();
        let i = &d.release.install;
        assert!(i.apps && i.extensions && i.binaries.is_empty() && i.bin_dir == Path::new("~/.local/bin"));
        assert_eq!((d.tag_prefix.as_str(), d.branching, d.release.latest), ("", Branching::Dev, true));
    }
}
