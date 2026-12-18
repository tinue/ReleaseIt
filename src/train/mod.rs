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
//! A member with `release: false` is never changed: after a release the train
//! prints the update commands its pins need, for its own publishing procedure.
//!
//! The train works on the product it is started in and on what that is built
//! on. Other members that pin one of these only get the pin; what comes after
//! them is not touched. Only `status` looks at the full train.
//!
//! The options are the single product's: `release train` makes pre-releases,
//! `--rc` release candidates, both pinned to the upstreams' `-pre` tags;
//! `--release` re-pins the candidates to the upstreams' releases, builds them
//! again and releases them; `--next` starts the next version of the released
//! members. `file` reads the members, `facts` finds out how each stands,
//! `plan` decides everything before anything is changed, `run` carries it
//! out. All of it comes from the repositories, so after a failure the same
//! command goes on where the train stopped. `report` says how all of it stands
//! (`status`), for the train or one project.
//!
//! `local` builds the members from their checkouts instead, in the same order:
//! each pin's `local` command with the upstream's path, then `local_build`. No
//! git, no GitHub; `--check` wants every member clean, `--strict` also pushed.

pub mod facts;
mod file;
mod local;
pub mod plan;
mod report;
mod run;

pub use file::{FILE_NAME, Select, Train, find};
pub use local::{local, local_one};
pub use plan::Mode;
pub use report::{status, status_one};
pub use run::{next, run};
