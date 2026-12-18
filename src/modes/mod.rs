pub mod next;
pub mod pre;
pub mod promote;
pub mod reopen;

use crate::build::{self, Phase};
use crate::ctx::Ctx;
use crate::state::Phase as State;
use anyhow::{Context, Result, bail};

/// Run `release.post_release`. The release is already out at this point, so a
/// failure says that it stands.
fn post_release(ctx: &Ctx) -> Result<()> {
    for c in &ctx.cfg.release.post_release {
        ctx.shell(c)
            .with_context(|| format!("the release is published, but this post_release command failed: {c}"))?;
    }
    Ok(())
}

/// Whether the current version has something to pre-release or release; says
/// why when it has not (released already, or nothing in it yet).
fn has_work(ctx: &Ctx) -> Result<bool> {
    let p = ctx.project();
    let tags = p.remote_tags()?;
    match p.nothing_to_release(p.phase(&tags)?, &tags)? {
        Some(why) => {
            println!("{why}");
            Ok(false)
        }
        None => Ok(true),
    }
}

/// A pre-release of a version whose `--release` was interrupted is refused.
fn refuse_promoting(ctx: &Ctx) -> Result<()> {
    let p = ctx.project();
    if p.phase(&p.remote_tags()?)? == State::Promoting {
        bail!("{} has its tag {}, but its release is not finished: run `release --release` again.", ctx.version, ctx.tag);
    }
    Ok(())
}

/// `release --build-only`: checks + local build steps; no git, no GitHub,
/// no notarization.
pub fn build_only(ctx: &Ctx) -> Result<()> {
    println!("{} {}  (build only)", ctx.cfg.name, ctx.version);
    for c in &ctx.cfg.checks {
        ctx.shell(c)?;
    }
    let work = tempfile::tempdir()?;
    let assets = build::run(ctx, Phase::BuildOnly, work.path())?;
    if assets.is_empty() {
        println!("Done.  Build-only: checks passed.");
    } else {
        println!("Done.  Build-only:");
        for a in assets {
            println!("  {}", a.display());
        }
    }
    Ok(())
}
