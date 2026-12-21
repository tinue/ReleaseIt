//! `release` — config-driven release tool. See README.md.

use anyhow::{Context, Result, bail};
use clap::{ArgGroup, Parser, Subcommand};
use releaseit::git::Strictness;
use releaseit::{appstore, config, ctx, modes, pins, sh, train, ui, version, winscan};
use std::path::{Path, PathBuf};

/// Release cycle:
///   release              pre-release "vX.Y.Z-pre" (repeatable; CHANGELOG stays open)
///   release --rc         release candidate: date the CHANGELOG entry, then as above
///   release --reopen     undo --rc's date: the CHANGELOG entry is open again
///   release --release    promote the pre-release to "vX.Y.Z" in place (squash-merge to main)
///   release --next       start the next cycle: cut dev-X.Y.Z from main, bump version
///   release --attach RUN finish the pre-release with CI run RUN, started earlier
///   release --local      build and install here, against the checkouts of what it pins
///   release status       how it stands: git, release, upstreams, version; changes nothing
///   release pins         the releases this project pins, against their upstreams
///   release pin NAME     re-pin NAME to its upstream's newest release (or TAG)
///   release train        several projects in the order of their pins (release-train.yaml):
///                        pre-releases; --rc, --release, --next and --local as for one
///   release train status how the train and each of them stand
///   release winscan      code that is likely to break on Windows (for `checks:`)
#[derive(Parser)]
#[command(name = "release", disable_version_flag = true, verbatim_doc_comment)]
#[command(group(ArgGroup::new("mode").args(["rc", "reopen", "release", "next", "build_only", "attach", "local"])))]
struct Cli {
    /// Run as if started in this directory.
    #[arg(short = 'C', global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    /// Print state-changing actions instead of running them.
    #[arg(long, global = true)]
    dry_run: bool,
    /// Answer yes to every confirmation prompt.
    #[arg(long, short = 'y', global = true)]
    yes: bool,

    /// Release candidate: stamp today's date on the CHANGELOG entry, then pre-release.
    #[arg(long)]
    rc: bool,
    /// Undo --rc: put the CHANGELOG entry's date back to the work-in-progress marker.
    #[arg(long)]
    reopen: bool,
    /// Promote the pre-release to the real release.
    #[arg(long)]
    release: bool,
    /// Start the next development cycle.
    #[arg(long)]
    next: bool,
    /// Run checks and local build steps only; no git, no GitHub, no notarization.
    #[arg(long)]
    build_only: bool,
    /// Build here against the checkouts of what the project pins (`local_build`): no git, no GitHub.
    #[arg(long)]
    local: bool,
    /// Finish the pre-release with this CI run (number or URL), already
    /// started for the -pre tag: wait for it, collect, publish.
    #[arg(long, value_name = "RUN", value_parser = releaseit::gh::parse_run_id)]
    attach: Option<u64>,
    /// With --next: the version to start instead of the configured bump.
    #[arg(long, value_name = "X.Y.Z", requires = "next")]
    version: Option<String>,
    /// With --rc: the pins may name pre-releases. For `release train --rc`.
    #[arg(long, hide = true, requires = "rc")]
    pre_pins: bool,
    /// With --rc: move the local tag `simplified` here instead of requiring it to be current.
    #[arg(long, requires = "rc")]
    mark_simplified: bool,
    /// With --local: first require a checkout without uncommitted changes.
    #[arg(long, global = true, conflicts_with = "strict")]
    check: bool,
    /// With --local: first require a clean and pushed checkout.
    #[arg(long, global = true)]
    strict: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

impl Cli {
    fn check_level(&self) -> Strictness {
        match (self.strict, self.check) {
            (true, _) => Strictness::Pushed,
            (_, true) => Strictness::Clean,
            _ => Strictness::None,
        }
    }
}

#[derive(Subcommand)]
enum Cmd {
    /// iOS/iPadOS: upload a TestFlight build, or (--release) set up the App Store version.
    Ios {
        /// Build the IPA only; no upload.
        #[arg(long, conflicts_with = "release")]
        build_only: bool,
        /// Upload metadata + screenshots and attach the already-uploaded build.
        #[arg(long)]
        release: bool,
    },
    /// How the project stands: git, its (pre-)release, what it is built on, its
    /// version and branch. Changes nothing; exits 1 when something is not in order.
    Status,
    /// The releases this project pins (`pins:`), against their upstreams' releases.
    Pins,
    /// Re-pin NAME to its upstream's newest final release, or to TAG; commit and push.
    Pin {
        name: String,
        tag: Option<String>,
    },
    /// The projects of a release-train.yaml in the order of their pins, up to the
    /// one the train is started in (or with -C); without an option: pre-releases.
    /// Other projects that pin one of these are re-pinned, not released.
    Train {
        #[command(subcommand)]
        action: Option<TrainAction>,
        #[command(flatten)]
        mode: TrainMode,
        /// With --rc or --release: move each member's local tag `simplified` instead
        /// of requiring it to be current.
        #[arg(long)]
        mark_simplified: bool,
        #[command(flatten)]
        select: train::Select,
        /// The train file (default: release-train.yaml here or above, or the one
        /// `train:` in release.yaml names).
        #[arg(long, short = 'f', global = true, value_name = "FILE")]
        file: Option<PathBuf>,
    },
    /// Find C++ and Rust code that is likely to break on Windows: paths spelled out in
    /// tests, native paths, line ends. Reads only; exits 1 when it finds something new.
    Winscan {
        /// Accept what there is now: write it to .winscan-baseline.
        #[arg(long)]
        baseline: bool,
    },
}

/// What the train does, as for a single product.
#[derive(clap::Args)]
#[group(multiple = false)]
struct TrainMode {
    /// Release candidates, each pinned to its upstreams' candidates.
    #[arg(long)]
    rc: bool,
    /// Release the candidates, each pinned to its upstreams' releases.
    #[arg(long)]
    release: bool,
    /// Start the next version of those that are released.
    #[arg(long)]
    next: bool,
    /// Build them from their checkouts: no git, no GitHub.
    #[arg(long)]
    local: bool,
}

#[derive(Subcommand)]
enum TrainAction {
    /// How the train and each member stand; changes nothing. Exits 1 when the
    /// train is not in order.
    Status,
    /// Gone.
    #[command(hide = true)]
    Run {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
    /// Gone.
    #[command(hide = true)]
    Local {
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        rest: Vec<String>,
    },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

/// The end of a status: 1 when something is not in order.
fn done(in_order: bool) -> Result<()> {
    if !in_order {
        std::process::exit(1);
    }
    Ok(())
}

fn run_train(
    ui: &ui::Ui,
    action: Option<&TrainAction>,
    mode: &TrainMode,
    mark_simplified: bool,
    level: Strictness,
    select: &train::Select,
    file: Option<&Path>,
) -> Result<()> {
    let here = Path::new(".");
    let find = || file.map_or_else(|| train::find(here), |f| Ok(f.to_path_buf()));
    let optioned = mode.rc || mode.release || mode.next || mode.local;
    anyhow::ensure!(!mark_simplified || mode.rc || mode.release, "--mark-simplified goes with --rc or --release");
    match action {
        Some(TrainAction::Run { rest }) if rest.iter().any(|a| a == "--pre") => {
            bail!("`release train run --pre` is now `release train`")
        }
        Some(TrainAction::Run { .. }) => bail!(
            "`release train run` is gone: `release train --rc` makes the release candidates, \
             `release train --release` releases them (`release train` alone: pre-releases)"
        ),
        Some(TrainAction::Local { .. }) => bail!("`release train local` is now `release train --local`"),
        Some(TrainAction::Status) => {
            anyhow::ensure!(!optioned, "release train status takes no mode option");
            anyhow::ensure!(level == Strictness::None, "--check and --strict go with --local");
            anyhow::ensure!(
                select.from.is_none() && select.only.is_empty() && select.skip.is_empty() && select.pin_only.is_empty(),
                "release train status shows the whole train: no --from, --only, --skip or --pin-only"
            );
            return done(train::status(&train::Train::load(&find()?)?)?);
        }
        None => {}
    }
    anyhow::ensure!(level == Strictness::None || mode.local, "--check and --strict go with --local");
    anyhow::ensure!(select.pin_only.is_empty() || !(mode.next || mode.local), "--pin-only goes with a pre-release, --rc or --release");
    let train = train::Train::started_in(&find()?, select, here)?;
    if mode.local {
        train::local(&train, ui, level)
    } else if mode.next {
        train::next(&train, ui)
    } else if mode.release {
        train::run(&train, ui, train::Mode::Release, mark_simplified)
    } else if mode.rc {
        train::run(&train, ui, train::Mode::Rc, mark_simplified)
    } else {
        train::run(&train, ui, train::Mode::Pre, false)
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    let mode_flags = cli.rc || cli.reopen || cli.release || cli.next || cli.build_only || cli.local || cli.attach.is_some();
    // The train is several projects: no release.yaml of its own.
    if let Some(Cmd::Train { action, mode, mark_simplified, select, file }) = &cli.cmd {
        anyhow::ensure!(!mode_flags, "put the train's options after the subcommand: release train --rc");
        if let Some(d) = &cli.dir {
            std::env::set_current_dir(d)?;
        }
        let ui = ui::Ui { dry_run: cli.dry_run, yes: cli.yes };
        return run_train(&ui, action.as_ref(), mode, *mark_simplified, cli.check_level(), select, file.as_deref());
    }
    // Any git repository: no release.yaml needed.
    if let Some(Cmd::Winscan { baseline }) = cli.cmd {
        anyhow::ensure!(!mode_flags, "release winscan takes no mode option");
        return done(winscan::run(cli.dir.as_deref().unwrap_or(Path::new(".")), baseline)?);
    }
    let level = cli.check_level();
    anyhow::ensure!(level == Strictness::None || cli.local, "--check and --strict go with --local");
    let root = sh::enter_repo_root(cli.dir.as_deref())?;
    let cfg = config::Config::load(&root)?;
    let version = version::VersionFile::new(&cfg.version)?.read(&root)?;
    let ctx = ctx::Ctx::new(cfg, root, version, ui::Ui { dry_run: cli.dry_run, yes: cli.yes });

    match cli.cmd {
        Some(Cmd::Ios { build_only, release }) => {
            anyhow::ensure!(!mode_flags, "put ios options after the subcommand: release ios --release");
            return appstore::ios::run(&ctx, build_only, release);
        }
        Some(Cmd::Status) => {
            anyhow::ensure!(!mode_flags, "release status takes no mode option");
            return done(train::status_one(&ctx.root)?);
        }
        Some(Cmd::Pins) => {
            anyhow::ensure!(!mode_flags, "release pins takes no mode option");
            return pins::print_status(&ctx.root, &ctx.cfg.pins);
        }
        Some(Cmd::Pin { name, tag }) => {
            anyhow::ensure!(!mode_flags, "release pin takes no mode option");
            let pin = ctx.cfg.pins.iter().find(|p| p.name == name).with_context(|| {
                let names: Vec<&str> = ctx.cfg.pins.iter().map(|p| p.name.as_str()).collect();
                format!("no pin `{name}` in release.yaml (pins: {})", if names.is_empty() { "none".into() } else { names.join(", ") })
            })?;
            return pins::repin(&ctx.ui, &ctx.root, pin, tag.as_deref()).map(|_| ());
        }
        Some(Cmd::Train { .. } | Cmd::Winscan { .. }) => unreachable!("handled above"),
        None => {}
    }
    if cli.local {
        train::local_one(&ctx.root, &ctx.cfg, &ctx.ui, level)
    } else if cli.next {
        modes::next::run(&ctx, cli.version.as_deref())
    } else if cli.reopen {
        modes::reopen::run(&ctx)
    } else if cli.release {
        modes::promote::run(&ctx)
    } else if let Some(run_id) = cli.attach {
        modes::pre::attach(&ctx, run_id)
    } else if cli.build_only {
        modes::build_only(&ctx)
    } else {
        let candidate = modes::pre::Candidate { pre_pins: cli.pre_pins, mark_simplified: cli.mark_simplified };
        modes::pre::run(&ctx, cli.rc.then_some(candidate))
    }
}
