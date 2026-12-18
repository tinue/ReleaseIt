# Proposal: release train use cases and one set of options

Status: proposed (2026-12-18), not implemented. Takes in the open points of
`proposal-train-preflight-resume.md` (2026-12-08) and the release TODOs of the
products; it replaces that document.

Unchanged: what a pre-release, a release candidate, a release and a local build
*are*, and where each happens. This is about which members take part, where the
train can be started, and what the options are called.

"Today" below was checked on 2026-12-18 with 0.6.0 (1110644): the scenarios in
throwaway repositories, and dry runs of the real Calc-U train.

## 1. The use cases against today's code

| # | Scenario | Today | Verdict |
|---|---|---|---|
| 1 | cuasm is released, no next version; sde has work | cuasm is skipped, sde is built on the pinned cuasm release (pre-release and release) | works |
| 2 | Only `--next` ran in a member, its pins are current | the train skips it | works |
| 3 | Only `--next` ran, and an upstream got a new (pre-)release | the train re-pins it, pushes the pin, then fails: no release notes | **fails** (R1, R2) |
| 4 | Only `--next` ran, plus a commit without a CHANGELOG line (a TODO) | the train fails: no release notes | **fails** (R1) |
| 5 | A member is released, no next version, and an upstream got a new (pre-)release | the train runs `--next` on it by itself, re-pins, then fails: no release notes | **fails** (R2) |
| 6 | `release` or `release --rc` where only `--next` ran | error: no CHANGELOG entry | **fails** (R3) |
| 7 | `release --next` a second time | error "branch exists", and the checkout is left on main | **fails** (R3) |
| 8 | `--next` for the train | does not exist; `train run` only offers it for the members it just released | **missing** (R4) |
| 9 | Work committed after a release, `--next` forgotten | the train says "nothing to do" and silently leaves the work out | **fails** (R5) |
| 10 | Train started in a downstream's directory | error: no `release-train.yaml` there | **fails** (R6) |
| 11 | A member's CI fails, the train is run again | `--pre` takes the pushed `-pre` tag as proof and says "nothing to do (pre-released)" | **fails** (R9) |
| 12 | Local build of a single product | only as `release train local --only M` | **missing** (R8) |

### Are there links in both directions?

No. A `release.yaml` names only its upstreams (`pins:`), by GitHub repository,
not by path. Nothing points downstream, and nothing points to the train file;
that is looked up only in the current directory. Even `products/calc-u-1600`,
in the same repository as the file, does not find it.

Once the file is found, the order is right wherever the train was started: it is
computed from the pins, upstreams first. So only the way to the file is missing.
Downstream links are not needed, and would be a second copy of what the pins say.

## 2. Requirements: which members take part

**R1. One definition of a member's state**, used by the train and by the single
product, read from origin and the CHANGELOG:

| State | Condition | Pre-release, `--rc`, `--release` | `--next` |
|---|---|---|---|
| released | the version's final tag is on origin | skip, unless an upstream has something new (R2) | start the next version |
| empty | not released, its CHANGELOG entry is empty or missing | as released | skip |
| open | not released, its CHANGELOG entry has text | take part | skip |

The CHANGELOG decides, not the commits. An empty member with commits other than
ReleaseIt's own is skipped with a warning that counts them, in case the
notes were forgotten.

**R2. A member whose upstream has something new must get a new version.** That
holds even if the new upstream is its only change; otherwise its own downstreams
would mix old and new. "Something new" is an upstream that takes part in this train,
an upstream that itself needs a new version (so it carries on down the chain), or a
release newer than the pin.

If such a member is released or empty, the train does not start. It reports every
such member at once, with the steps to take, and does none of them itself:

    The train does not start; nothing was changed:
      sde: cuasm 1.1.0 is in this train, but sde has no version to take it.
           1.0.0 is released:
             release -C ../../sharp/common/Sharp-Data-Exchange --next
             then add to its CHANGELOG, commit and push:  - **cuasm 1.1.0**
      sdk: cuasm 1.1.0 is in this train, but sdk has no version to take it.
           1.1.0 is started, its CHANGELOG entry is empty:
             add to it, commit and push:  - **cuasm 1.1.0**

`--skip sde` remains the deliberate way around it: sde stays on its last release, and
the train warns which downstreams therefore do not get the new cuasm.

This replaces the automatic `--next`, the stop for missing notes halfway through a
train, and the automatic release of a released product whose vendored library
another product re-pinned: that product is now reported like any other.

**R3. The single product skips too**: `release`, `--rc`, `--release` and `--next`
on a member they do not apply to say why, change nothing and exit 0. `--next`
checks before it switches branches. `--next --version X.Y.Z` keeps its errors.

**R4. `release train --next`** runs `--next` on the released members only. After
a `release train --release` the train asks one question, whether to do that now;
under `-y` it only names the command.

**R5. Forgotten `--next` is an error, not silence.** A released member whose
files differ from its release tag stops the pre-flight check (R10): "1.0.0 is
released, but 3 files changed since: `release --next`, or `--skip sde`". Compared
by content, since on dev branching the tag is on the squash commit. For a product
in a shared repository only its own directory counts; changes in the shared
`library/` are a warning. `train status` uses the same comparison: today it counts
the released commits again as "since".

## 3. Requirements: starting anywhere

**R6. `release.yaml` gets `train:`**, the path to the train file, relative to it:

    train: ../Calc-U/release-train.yaml

The train file is looked up in this order: `-f FILE`; `release-train.yaml` in the
current directory or above it, up to the repository's top; `train:` of the
project's `release.yaml`. The train then always covers all members, upstreams
first, and prints which file it uses. It is an error when `train:` leads to a file
that does not list this project. Needed in cuasm, sde and Calc-U-SDK; the
emulators find the file above them. The site has no `release.yaml` and needs `-f`.

## 4. Requirements: the same options everywhere

**R7. The train takes the single product's options:**

| | Single product | Train | Train today |
|---|---|---|---|
| Build locally, no GitHub | `release --local` (new) | `release train --local` | `train local` |
| Pre-release | `release` | `release train` | `train run --pre` |
| Release candidate | `release --rc` | `release train --rc` | (none) |
| Release | `release --release` | `release train --release` | `train run`, together with the candidate |
| Next version | `release --next` | `release train --next` | (none) |
| State | `release pins` | `release train status` | unchanged |

Today the train without an option does the most (candidate *and* release), the
single product the least. `--from`, `--only`, `--skip` and `--pin-only` stay.
`--check` and `--strict` go with `--local`, in both forms. `train run` and
`train local` go away: they end with an error that names the new form; they are not kept as
aliases, because `train run` without an option would change its meaning.
`--reopen`, `--attach` and `--build-only` stay single-product only.

**R7a. What `train --rc` and `train --release` do with the pins.** This is the one
place where the train cannot just repeat the single command. `--rc` refuses a pin
on a `-pre` tag, and while the train makes candidates its upstreams have only
`-pre` tags.

- `train --rc`: per open member, pin to the upstreams' `-pre` (their candidates),
  date the CHANGELOG, build. The train may pin a candidate to a `-pre` of a member;
  `release --rc` alone still refuses it.
- `train --release`: first every open member must have a finished, current
  candidate; otherwise nothing starts. Then per member, upstreams first: re-pin
  from the `-pre` to the release; if that changed anything, build the candidate
  again; promote. No release ever names a `-pre` tag, as now.

The price: a member with an upstream in this train is built twice, once as the
candidate and once on the final pin. For the Calc-U train as it stands that is four
of five members (all but cuasm). `train run` builds each once, but offers no
moment at which all candidates exist and nothing is released.

Decided 2026-12-18: the second build stays. Recognising by its commit hash that a tag
only moved, and then not building, would save it, but adds a rarely used path that
is hard to test. A full build on the final tags is the only proof.

**R7b. "Current" for products that share `main`.** The candidates of calc-u-1600
and calc-u-1403 come from different commits, as dating the second moves `main` past the
first. So a `-pre` is current when nothing changed since its tag except in other
products' directories; today only a tag exactly at HEAD counts. This also avoids
re-building calc-u-1600 for a commit that only touches calc-u-1403.

**R7c. A pin on a `-pre` is a tag and a commit.** The tag says where the build is, the
commit which build it is. The train refuses to pin a member to a `-pre` when that pin
has no `read.commit`, in the pre-flight check, naming the `release.yaml` to complete.
Pins on final tags do not need it: those tags never move. `release pin NAME TAG-pre`
by hand only warns.

**R8. `release --local`** runs each pin's `local` command, with the upstream's
checkout found through the train file (R6), then `local_build`; the upstreams are
not built. It prints their commit and whether they are dirty. Same code as
`train --local --only M`. Without `local_build` it is an error naming the key.
`train --local` builds all members whatever their state: trying a change needs no
new versions yet. It lists the members that a pre-release train would stop for (R2).

## 5. Requirements: safe to start, safe to repeat

From `proposal-train-preflight-resume.md`, adapted to the above.

**R9. A pre-release counts only when it is finished.** As its last step ReleaseIt
records the built commit in the GitHub pre-release; the `-pre` tag alone proves
nothing. When the tag is there but the build is not finished, `release`, `--rc` and
the train go on with the CI run of that commit: wait for it, re-run its failed
jobs, or collect its result, as `--attach` does. If there is no such run, they cut
again. An interrupted `--release` (tag pushed, GitHub release not yet moved) is
finished by running it again, and does not count as released until then.

**R10. The pre-flight check** looks at every member that will take part, reports
all problems together and starts nothing if there is one:

- clean and pushed (done today);
- on the right branch; on dev branching, main can be fast-forwarded to it, and no newer
  dev branch exists on origin;
- a member that needs a new version for its upstream (R2), and a forgotten `--next`
  (R5); for `--release`, a missing or outdated candidate (R7a);
- for `--rc` and `--release`, a pin to a project outside the train that is a `-pre`
  or whose tag is gone;
- for a pre-release and `--rc`, a pin to a member without `read.commit` (R7c);
- `gh` is logged in.

**R11. The release date.** GitHub shows the date of the first `-pre` of a version,
not of its release. Setting the release to draft and back at `--release` should
renew it. To be tried on a scratch repository first: tag, assets and "Latest" must
survive.

**R12. The summary names the members**: "Released: cuasm v1.1.0, sde v1.1.0.
Skipped: sdk (released, nothing new)." Today it lists bare tags.

**R13. GitHub Actions are started only by `release`**, by dispatch: no workflow runs on a
push, a tag or a pull request, and none publishes. `kind: github-tag-push` is therefore
gone. The one exception is Calc-U-Site, which a push to main publishes.

## 6. Changes in the products

`train:` can only go in once a `release` that knows it is installed: an older one
refuses a `release.yaml` with an unknown key. The pin-by-commit changes need
nothing new: the 0.6.0 build installed on this Mac already reads them.

| Project | Change | Source |
|---|---|---|
| cuasm, sde, SDK | `train:` | R6 |
| cuasm, sde | `release.yml` by dispatch only, without its `publish` job; `github-dispatch` in `release.yaml` | R13 |
| sde | `ci.yml` deleted; its `--no-default-features` test into `checks` | R13 |
| SDK | `commit: '(?m)^CUASM_COMMIT=(\S+)'` in the cuasm pin's `read` | its TODO.md |
| sde | `commit: 'Calc-U-Asm\?tag=[^#]+#([0-9a-f]+)'`, `commit_file: Cargo.lock` | its todo.md, 10 |
| Calc-U | `pin.sh` takes `{commit}` and writes `vendor/sharpdx/COMMIT`; `commit` and `commit_file` in both emulators | its TODO.md |
| SDK | `pin-cuasm.sh`: changed digests after `-pre` to release are expected unless the `-pre` was the candidate; no "WARNING" | old proposal, 5 |
| Calc-U-59 | `local_build: [../../tools/run_qt.sh 59 --build]` | R8 |
| ReleaseIt | `local_build: [./install.sh]` | R8 |
| Kaldris | `local_build: [./run.sh]` (the Debug app, beside the released one) | R8 |
| cuasm, sde, Calc-U | the new option names in CLAUDE.md, docs and `release-train.yaml` | R7 |

The three pin-by-commit TODOs come first: without them R7c refuses every pre-release
train. They already help today: the dry run wants to re-pin all four downstreams to
the `v1.1.0-pre` they already name, because ReleaseIt is not told where the pinned
commit is recorded. No other TODO of the products concerns ReleaseIt.

## 7. Order of work

1. R1 to R5: the states, and everything that skips.
2. R6 to R8: finding the train, the options, `--local`.
3. R9, R10, R12: finished builds, pre-flight check, summary.
4. The changes in the products (6): pin by commit before the new `release` is
   installed, the rest after it.
5. R11, on its own, after the trial.

Each row of the table in 1 becomes a test, plus: the train started from a
downstream, a `train:` that leads to the wrong file, `train --rc` followed by
`train --release` over two members, two products on one `main`, and the removed
forms `train run` and `train local`.

## 8. Decided (2026-12-18)

- **A released or empty member below a new upstream** needs a new version. The train
  reports it with the solution and does not do it by itself (R2).
- **Two builds per downstream** are accepted for a full build on clean tags (R7a).
- **A pin on a `-pre` always carries its commit**; the train enforces it (R7c).
- **GitHub Actions only by dispatch** from `release`; sde's `ci.yml` is deleted (R13).
- **`release` or `--rc` on a finished pre-release of the same state** skips, exit 0. To
  build again takes a new commit (R3, R9).
