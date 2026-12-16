//! `release` — config-driven release tool. See README.md.

use anyhow::{Context, Result};
use clap::{ArgGroup, Parser, Subcommand};
use releaseit::{appstore, config, ctx, modes, pins, sh, train, ui, version};
use std::path::PathBuf;

/// Release cycle:
///   release              pre-release "vX.Y.Z-pre" (repeatable; CHANGELOG stays open)
///   release --rc         release candidate: date the CHANGELOG entry, then as above
///   release --reopen     undo --rc's date: the CHANGELOG entry is open again
///   release --release    promote the pre-release to "vX.Y.Z" in place (squash-merge to main)
///   release --next       start the next cycle: cut dev-X.Y.Z from main, bump version
///   release --attach RUN finish the pre-release with CI run RUN, started earlier
///   release pins         the releases this project pins, against their upstreams
///   release pin NAME     re-pin NAME to its upstream's newest release (or TAG)
///   release train        several projects in the order of their pins (release-train.yaml)
///   release train run --pre  … pre-released only, each pinned to its upstreams' pre-releases
///   release train local  … built from their checkouts (--check: clean, --strict: and pushed)
#[derive(Parser)]
#[command(name = "release", disable_version_flag = true, verbatim_doc_comment)]
#[command(group(ArgGroup::new("mode").args(["rc", "reopen", "release", "next", "build_only", "attach"])))]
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
    /// Finish the pre-release with this CI run (number or URL), already
    /// started for the -pre tag: wait for it, collect, publish.
    #[arg(long, value_name = "RUN", value_parser = releaseit::gh::parse_run_id)]
    attach: Option<u64>,
    /// With --next: the version to start instead of the configured bump.
    #[arg(long, value_name = "X.Y.Z", requires = "next")]
    version: Option<String>,

    #[command(subcommand)]
    cmd: Option<Cmd>,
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
    /// The releases this project pins (`pins:`), against their upstreams' releases.
    Pins,
    /// Re-pin NAME to its upstream's newest final release, or to TAG; commit and push.
    Pin {
        name: String,
        tag: Option<String>,
    },
    /// Release the projects of a release-train.yaml in the order of their pins.
    Train {
        #[command(subcommand)]
        action: TrainAction,
        /// The train file (default: release-train.yaml in the current directory).
        #[arg(long, short = 'f', global = true, value_name = "FILE")]
        file: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum TrainAction {
    /// What each member would do; runs nothing.
    Status,
    /// Re-pin, release candidate and release, member by member, asking before each.
    Run {
        /// Pre-releases only: a plain `release` per member, each pinned to its
        /// upstreams' `-pre` tags; no release candidate, no release.
        #[arg(long)]
        pre: bool,
        /// Start at this member (the ones before are taken as done).
        #[arg(long, value_name = "MEMBER")]
        from: Option<String>,
        /// Only these members (or groups).
        #[arg(long, value_name = "MEMBER", num_args = 1..)]
        only: Vec<String>,
        /// Leave these members (or groups) out.
        #[arg(long, value_name = "MEMBER", num_args = 1..)]
        skip: Vec<String>,
        /// Only re-pin these members (or groups): commit, push, release none of them.
        #[arg(long, value_name = "MEMBER", num_args = 1..)]
        pin_only: Vec<String>,
    },
    /// Build the members from their checkouts, upstreams first: no git, no GitHub.
    Local {
        /// First require every member to have no uncommitted changes.
        #[arg(long, conflicts_with = "strict")]
        check: bool,
        /// First require every member to be clean and pushed (what `run` checks).
        #[arg(long)]
        strict: bool,
        /// Start at this member.
        #[arg(long, value_name = "MEMBER")]
        from: Option<String>,
        /// Only these members (or groups).
        #[arg(long, value_name = "MEMBER", num_args = 1..)]
        only: Vec<String>,
        /// Leave these members (or groups) out.
        #[arg(long, value_name = "MEMBER", num_args = 1..)]
        skip: Vec<String>,
    },
}

fn main() {
    if let Err(e) = real_main() {
        eprintln!("Error: {e:#}");
        std::process::exit(1);
    }
}

fn real_main() -> Result<()> {
    let cli = Cli::parse();
    // The train is several projects: no release.yaml of its own.
    if let Some(Cmd::Train { action, file }) = &cli.cmd {
        if let Some(d) = &cli.dir {
            std::env::set_current_dir(d)?;
        }
        let file = file.clone().unwrap_or_else(|| PathBuf::from(train::FILE_NAME));
        let ui = ui::Ui { dry_run: cli.dry_run, yes: cli.yes };
        return match action {
            TrainAction::Status => train::status(&file),
            TrainAction::Run { pre, from, only, skip, pin_only } => {
                train::run(&file, &ui, *pre, from.as_deref(), only, skip, pin_only)
            }
            TrainAction::Local { check, strict, from, only, skip } => {
                use releaseit::git::Strictness;
                let level = if *strict {
                    Strictness::Pushed
                } else if *check {
                    Strictness::Clean
                } else {
                    Strictness::None
                };
                train::local(&file, &ui, level, from.as_deref(), only, skip)
            }
        };
    }
    let root = sh::enter_repo_root(cli.dir.as_deref())?;
    let cfg = config::Config::load(&root)?;
    let version = version::VersionFile::new(&cfg.version)?.read(&root)?;
    let ctx = ctx::Ctx::new(cfg, root, version, ui::Ui { dry_run: cli.dry_run, yes: cli.yes });

    let mode_flags = cli.rc || cli.reopen || cli.release || cli.next || cli.build_only || cli.attach.is_some();
    match cli.cmd {
        Some(Cmd::Ios { build_only, release }) => {
            anyhow::ensure!(!mode_flags, "put ios options after the subcommand: release ios --release");
            return appstore::ios::run(&ctx, build_only, release);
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
        Some(Cmd::Train { .. }) => unreachable!("handled above"),
        None => {}
    }
    if cli.next {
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
        modes::pre::run(&ctx, cli.rc)
    }
}
