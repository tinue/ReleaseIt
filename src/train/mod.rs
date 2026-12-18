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

pub mod facts;
mod file;
mod local;
pub mod plan;
mod run;

pub use file::FILE_NAME;
pub use local::local;
pub use run::{run, status};
