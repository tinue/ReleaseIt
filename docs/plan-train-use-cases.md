# Implementation plan: release train use cases (0.6.0)

For `proposal-train-use-cases.md` (R1 to R13). Approved 2026-12-18.

## Context

The proposal describes where `release train` fails today: members
with only `--next` run, forgotten `--next`, a failed CI run taken as done, no way to start from a
downstream, and options that differ from the single product's. One
addition since:

**GitHub Actions are started only by `release`** (decided today). Checked in the workflows and in the
runs on GitHub: Calc-U complies. cuasm and sde do not (`release.yml` runs on the `-pre` tag push), nor
does sde's `ci.yml` (push to main, pull requests). Both products change to dispatch, and ReleaseIt
drops `github-tag-push`.

Also decided today:
- sde's `ci.yml` is deleted.
- Calc-U-Site stays as it is: a push publishes it. It is the one exception.
- `release` / `--rc` on a finished pre-release of the same state skips with exit 0, for every product.

Out of scope: R11 (release date, after a trial on a scratch repository); Java and apa102-pi.

## Structure

- `src/state.rs` (new): facts of one project and its state. Takes a directory, not the current one.
  - Version: released, empty, open, **or promoting** (final tag there, GitHub release not yet moved).
  - Pre-release: none, unfinished, finished, outdated.
- `src/train/` instead of `src/train.rs`: `file.rs` (find, read, order, select), `plan.rs` (facts in, plan
  out; no git, no `gh`), `run.rs`, `local.rs`.
- `--dry-run`, the pre-flight check and the real run use the same plan.
- Reuse: `git::checkout_problems`, `pins::{status, current_at, repin, repo_path}`, `changelog::{notes,
  for_audience}`, `gh::{watch, after_failure}`, `modes::pre::build_and_publish`, and from `train.rs`
  `order`, `select`, `expand`, `upstream_of`, `is_bookkeeping`.

## Steps

Each is one commit with its tests, on dev-0.6.0, with `cargo test` and clippy clean. The first one also
brings `docs/plan-train-use-cases.md`, updated to this plan, and adds the trigger decision to the proposal.

| # | Step | Covers | Main files |
|---|---|---|---|
| 1 | Split `train.rs`, nothing else changes; existing tests untouched | - | `train/` |
| 2 | `state.rs`; `release`, `--rc`, `--release`, `--next` skip with exit 0 | R1, R3 | `state.rs`, `modes/`, `gh.rs`, `version.rs` |
| 3 | Dispatch only: remove `github-tag-push`; `as:` of an artifact becomes optional | triggers | `config.rs`, `build/`, `modes/pre.rs` |
| 4 | Finished builds: marker, going on with a CI run, finishing an interrupted `--release` | R9 | `gh.rs`, `build/ci.rs`, `modes/{pre,promote}.rs` |
| 5 | `plan.rs`: who takes part, who needs a version, all problems in one list | R2, R5, R7b, R7c, R10 | `train/plan.rs`, `pins.rs` |
| 6 | Options `train`, `--rc`, `--release`, `--next`; `run` and `local` refused; summary with names | R4, R7, R7a, R12 | `main.rs`, `train/run.rs` |
| 7 | `train:` and finding the file | R6 | `config.rs`, `train/file.rs` |
| 8 | `release --local`, `train --local` | R8 | `train/local.rs`, `main.rs` |
| 9 | README, CHANGELOG, help text, `examples/`, own `local_build` | - | |

## Details that need care

**State (step 2)**
- `gh::view` returns "none" for *any* failure. With R9 a lost login or connection would look like "not
  released". It must tell `release not found` (gh's message, checked) from other errors, which stop.
- `--next` works out the next version from `origin/main` (`git show`) before it stashes or switches. If
  the next branch exists it names it and exits 0. `--next --version` keeps its errors.

**Dispatch only (step 3)**
- `kind: github-tag-push` still loads, so that the rest of `release` and the train work on such a project;
  whatever would start its build refuses, naming `github-dispatch`. The train reports it as a problem.
- Without `as:` the asset keeps its file name. cuasm's and sde's `.pkg` names contain the version, and
  `SHA256SUMS` lists names.

**Finished builds (step 4)**
- Marker: `<!-- releaseit: built <commit> -->` in the pre-release's notes, written last, after all assets.
  It counts only if its commit is the tag's. Promotion replaces the notes.
- Unfinished with a run for that commit: wait, re-run failed jobs, or collect. No run: dispatch again.
  Locally built members (SDK) are cut again. `checks` do not run again when going on with a run.
- GitHub lists a new run late, so the search polls for a while. Poll times get an environment override for
  the tests, like `RELEASEIT_PROJECT_LIST`; otherwise these tests take minutes.
- Existing pre-releases have no marker and count as unfinished once.

**Interrupted `--release` (step 4)**
- After the push to main: main's tree already equals the `-pre` tag's, so skip the merge and tag it. Today
  the second run fails with "nothing to commit".
- A failure must not leave the checkout on main, or the second run is refused. A guard returns to the dev
  branch, before the stash is restored.
- The fast-forward check does not apply to a "promoting" member: main is ahead of it by design.
- Final release there but `-pre` tag left over: remove the tag, run `post_release`.

**Plan (step 5)**
- "Other products' directories" (R7b) are the directories of the other tracked `release.yaml` files in the
  repository, not only train members. Otherwise a commit to Calc-U-59 would outdate the emulators.
- `train --release` run again: a candidate is accepted if only its pin files changed since, or if its pins
  already name final releases and its build is unfinished. Everything else needs `train --rc`.
- A "promoting" member blocks a pre-release or `--rc` train, with the command that finishes it.
- Two products on one `main`: calc-u-1600's re-pin outdates calc-u-1403's candidate, which is right.

**Options (step 6)**
- `train` is handled before the mode options are checked, so `release --rc train` would ignore `--rc` and
  start a pre-release train. Mode options before `train` become an error.
- `--rc` with a `-pre` pin is allowed only through a hidden option the train passes.

## Tests

- `plan.rs` unit tests: the 12 scenarios of the proposal, and the chain cuasm open, sde released, emulators
  open (sde is reported, nothing starts).
- `tests/pins.rs`: `train --rc` then `--release`; failure in the second member, same command again; two
  products on one `main`; started from a downstream; wrong `train:`; `train run`, `train local` and
  `release --rc train` refused.
- `tests/lifecycle.rs`: skips; `--next` twice; unfinished build continued (dispatch and local);
  `--release` interrupted at each point; `gh` without login is an error, not "not released".
- Rewritten on purpose: automatic `--next`, releasing a product whose shared library changed, cutting
  twice on one commit (`full_cycle`), anything using `github-tag-push`.
- The fake `gh` learns release notes (`body`), `release not found` and several runs.

## Verification

1. Per step: `cargo test --no-run`, then clippy, `cargo test --lib`, `--test lifecycle`, `--test pins` and
   `--test renew_certs` at the same time. Nothing is left out.
2. At the end: `--dry-run` of the real train with the new build, `--rc` and pre-release, started from Calc-U,
   sde and cuasm. Read the problem list against `train status`. Nothing is published.

## Rollout, after the steps

These change other repositories or publish, so I ask before each one.

1. **Pin by commit** in SDK, sde and Calc-U (proposal, section 6). Without it R7c refuses every pre-release
   train, so it comes before the dry runs.
2. **Release ReleaseIt 0.6.0**, which also installs it.
3. **cuasm and sde to dispatch**, directly after 2, because the new `release` refuses to build
   their old `release.yaml` and the old one does not know `as:` as optional:
   - `release.yml`: only `workflow_dispatch: {}`; drop the `tag` input and the `publish` job. In cuasm a
     small job makes `SHA256SUMS` as an artifact, which the SDK's `install.sh` needs.
   - `release.yaml`: `github-dispatch` with the artifacts. Compare the resulting asset names with those of
     `v1.1.0-pre`: 9 for cuasm, 7 for sde.
   - sde: delete `ci.yml`, move its `--no-default-features` test into `checks`, and drop the `[skip ci]`
     trailer.
   - Their `-pre` is then cut again. That run is the first real proof of the dispatch.
4. **Products**: `train:`, `local_build`, the option names in their docs, and the global CLAUDE.md
   where it names `release train local`. Until 3 and 4 are done, the dry runs from sde and cuasm need
   `-f`; repeat them without it afterwards.
5. First real use: `release train --local`, then `release train`.
