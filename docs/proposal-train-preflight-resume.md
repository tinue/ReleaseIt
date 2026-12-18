# Proposal: early refusals, a train pre-flight check, resuming a train, the release date, small fixes

Status: superseded by `proposal-train-use-cases.md` (2026-12-18), which takes in
its open points. Proposed 2026-12-08, not implemented. Found while running the first
`release train run` over cuasm, Sharp-Data-Exchange, Calc-U-SDK and the
Calc-U emulators.

## What happens today

- A plain `release` checks only that the CHANGELOG has a non-empty
  `## [X.Y.Z]` section. It does not refuse a dated entry, and it does not
  check whether `vX.Y.Z` already exists.
- A forgotten `--next` on a **dev-branch** repository is caught only
  indirectly and late: the fast-forward-into-main check fails ("main has
  commits not on this branch"), because main holds the release's squash
  commit.
- On a **trunk** product (the Calc-U emulators) nothing catches it: it would
  cut a new pre-release of a version that is already released.
- `--rc` with a CHANGELOG entry that is already dated, and the `-pre` tag
  already at HEAD (cuasm on 2026-12-08, after an earlier `--rc` at 16:39):
  `--rc` makes no commit, the tag push is "Everything up-to-date", no push
  event reaches GitHub, and `release` waits 5 minutes for a CI run that
  never starts, then fails.
- The train runs `release --next` on its own for a released member that
  needs a re-pin. Starting a new version should be the user's decision.

## 1. ReleaseIt refuses early

- `release` and `release --rc` refuse when `<tag_prefix>vX.Y.Z` exists:
  "X.Y.Z is released; `release --next` first".
- When origin's `-pre` tag already points at HEAD and the build includes a
  `github-tag-push` step, the push cannot start a run. Fail at once, naming the
  ways on: `release --attach RUN` to finish that commit's CI run, or a new
  commit to re-cut (for a dated entry: `release --reopen`, then `--rc`).

## 2. The train checks every member before it starts

`release train run` first checks all members it will touch, and starts
nothing if any check fails. It reports every problem in one list:

- the right branch (dev branching: not main; trunk: main or a maintenance
  branch), a clean tree, in sync with origin (**done**: clean and in sync, shared
  with `release train local --strict`), and for dev branching
  fast-forwardable into main;
- a member that needs a re-pin but whose version is already released:
  refused with "run `release --next` in <member>", where today the train runs
  `--next` itself;
- a dated CHANGELOG entry on an unreleased version (a leftover `--rc`):
  refused with "`release --reopen`, or leave it to resume" (see 3);
- pins to projects outside the train that are `-pre` tags or tags that are
  gone (the `--rc` guard would refuse them later, mid-train);
- `gh` logged in and the members' tools present.

## 3. Resuming a train like `release --attach`

Today `release train run` again already skips released members ("nothing to
do"), and `--from M` starts at a member. What is missing is the member whose
CI run failed (e.g. a passing outage at Apple's notary service in member 2):
re-running its `release --rc` meets the tag already at HEAD (see 1).

The train detects that state per member: the release candidate was cut
(origin's `-pre` tag at HEAD, the entry dated) but no finished pre-release
of that commit exists. Then:

- CI run for the tag's commit still running: wait for it;
- failed: re-run its failed jobs (as `release` does), wait, collect;
- succeeded: go on to `release --release`.

So after a failure a plain `release train run` continues: member 1 is
skipped as released, member 2 picks up its existing run. For the case where
the run cannot be found: `release train run --from M --attach RUN` passes
`--attach RUN` to member M.

## 4. The release's date is the promotion's

`--release` promotes the pre-release in place (`gh release edit --tag`): the
same release object, the release candidate's assets, no rebuild. GitHub
shows that object's `published_at`, which is when it was first published:
the first `vX.Y.Z-pre` of the version. cuasm 0.9.0, promoted at 19:46 UTC on
2026-12-08, showed "released 4 hours ago" (published 15:15, the first
`v0.9.0-pre`); its assets were the release candidate's, from 19:46.

Each pre-release and the release candidate run the pipeline again and
replace the assets in that object; the promotion runs nothing, by design.
Only the date is misleading.

Proposed: at `--release`, after retargeting, set the release to draft and
straight back to published (`gh release edit TAG --draft=true`, then
`--draft=false`). GitHub then stamps a new `published_at`; the assets and
the tag are untouched. For that moment the release is a draft, which the
public does not see; `--release` verifies the published release afterwards,
as it does now. Check first that un-drafting does not change the tag, the
assets or the "Latest" mark (`release.latest`).

## 5. Small fixes seen in the first train run

- **The SDK's pin warning** (`Calc-U-SDK/tools/pin-cuasm.sh`, not ReleaseIt):
  moving the pin from `vX.Y.Z-pre` to `vX.Y.Z` printed "WARNING … other
  bytes in" all four cuasm assets. Expected there: the SDK was pinned to the
  pre-release built at 19:12, and cuasm's release candidate at 19:43 rebuilt
  every asset. The digests stay the same only when the pinned `-pre` is the
  release candidate itself (the promotion republishes nothing). The message
  should say that: "the digests differ from the pinned pre-release's: it was
  not the release candidate, which built them again", not imply a fault.
- **The train's summary** printed "Released: v0.9.0, v0.9.0, v0.9.0". It
  should name the members: "Released: cuasm v0.9.0, sde v0.9.0, sdk v0.9.0",
  and list the members only re-pinned (`--pin-only`) apart.

## Tests

- `release` / `--rc` refused for a released version (dev and trunk).
- `--rc` with the `-pre` tag at HEAD fails at once with the hint.
- Pre-flight: a forgotten `--next`, a dirty member and a leftover dated entry
  are all reported together and nothing is changed.
- Resume: a train whose second member's CI failed is run again; the first is
  skipped, the second's failed jobs re-run, the train completes.
- `--release` (fake `gh`): the draft toggle runs after the retarget, and the
  verification sees a published, non-draft release.
- Train summary: the released members by name and tag, and the pin-only ones
  apart.
