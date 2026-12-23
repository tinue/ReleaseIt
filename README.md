# ReleaseIt

One release tool, `release`, for several projects. Each project describes
itself in a `release.yaml` at its repository root; the tool handles the rest of
the release cycle the same way everywhere: GitHub pre-releases, release
candidates, promotion to the final release, and starting the next version.

It replaces the per-project `bin/release` scripts that used to be copied from
project to project and then drifted apart.

> **Why this repository is public:** only because other public repositories
> of mine release through it, and I want everything they depend on to be
> transparently available. It is not meant to be useful for anyone else's
> projects. There is no support: issues, discussions and pull requests are
> not accepted.

## Install

macOS only:

```sh
./install.sh        # cargo build --release, copy release + renew-certs to ~/Applications
```

`~/Applications` must be on `PATH`. Prerequisites depend on the project:
`git` and [`gh`](https://cli.github.com) (`gh auth login`) always; Xcode,
`create-dmg` (`brew install create-dmg`), a Developer ID Application identity
and notarytool credentials for local macOS builds; `zip` for `extra_assets`;
the 1Password CLI `op` (`brew install 1password-cli`, with *Integrate with
1Password CLI* enabled in the app) for `renew-certs backup`.

## The release cycle

```
release                 pre-release: build, publish/update GitHub pre-release vX.Y.Z-pre
release --rc            release candidate: date the CHANGELOG entry, then as above;
                        wants the local tag `simplified` to be current
release --reopen        undo --rc: the CHANGELOG entry is open again
release --release       promote vX.Y.Z-pre to vX.Y.Z in place
release --next          start the next cycle: cut dev-X.Y.Z from main, bump the version
release --build-only    checks + local build steps only (no git, GitHub or notarization)
release --local         build and install here, against the checkouts of what it pins
release --attach RUN    finish the pre-release with CI run RUN, started earlier
release ios             iOS TestFlight upload            (projects with an appstore: section)
release ios --release   App Store Connect version setup
release status          how it stands: git, release, upstreams, version and branch
release pins            the releases this project pins, against their upstreams
release pin NAME [TAG]  re-pin NAME (default: its upstream's newest release); commit, push
release train           several projects, in the order of their pins (release-train.yaml):
                        pre-releases; --rc, --release, --next, --local as for one project
release train status    how the train and each of them stand
release winscan         code that is likely to break on Windows, see below
```

Global options: `--dry-run` prints every state-changing action instead of
running it, `-y/--yes` answers all prompts with yes, `-C <dir>` runs as if
started there.

A mode that does not apply to the version's state says why, changes nothing and
exits 0. What counts is origin, the GitHub release and the CHANGELOG:

| The version is | because | `release`, `--rc`, `--release` | `--next` |
|---|---|---|---|
| released | its tag and its GitHub release exist | skip | starts the next one |
| empty | its CHANGELOG entry is empty or missing | skip; commits since the last release are counted, in case the notes were forgotten | skip |
| open | its CHANGELOG entry has text | run | skip |

1. **`release`**, any number of times while work continues. Runs from a
   development branch that is pushed, has no staged changes and fast-forwards
   into main (unstaged changes are offered to be stashed and are restored at
   the end). The CHANGELOG must have a non-empty `## [X.Y.Z]` section; it stays
   open (`- work in progress`). Pushes the disposable `vX.Y.Z-pre` tag (moved
   with `-f` on every re-cut), runs the build steps and publishes all assets to
   the GitHub pre-release of that tag. A re-cut replaces the assets: one an
   earlier run uploaded and this build does not have is removed.
   As the last step the built commit is recorded in the pre-release's notes,
   invisibly: only then does it count as finished. `release` again without a
   change since does nothing (in a repository with several products a commit
   to another product is no change); to build again, commit something, an
   empty commit will do. An unfinished one (CI failed, `release` was stopped)
   is gone on with: `release` waits for the commit's CI run, re-runs its
   failed jobs or just collects it, and dispatches a new one if there is none
   or it was cancelled. What is built only on this Mac is built again.
   When GitHub can't report on the CI run (it can answer 404 for a run it just
   started), `release` asks again for about 2 minutes before it stops.
   **`release --attach <run>`** (a run number or URL) does that with a run you
   name. It finishes a pre-release whose `release` stopped after starting CI: it waits for that run (re-running
   failed jobs as usual), collects its artifacts, runs the local build steps
   and publishes, without moving the tag, dispatching or running the checks.
   The run must have built the commit the `-pre` tag points at on origin, the
   config must have exactly one CI step, and with local steps the checkout must
   be at that commit.
2. **`release --rc`**: the same, but first replaces the open header
   (`## [X.Y.Z] - <wip_marker>` or a bare `## [X.Y.Z]`) with today's date,
   commits and pushes. A date already there is never overwritten.
   **`release --reopen`** undoes that (an accidental or premature `--rc`):
   the dated header goes back to `- <wip_marker>`, committed and pushed. The
   `-pre` tag and pre-release stay; the next `release` re-cuts them. Refused
   once `vX.Y.Z` exists.
   **The tag `simplified`** says how far the code was simplified. `--rc`
   refuses, before it changes anything, unless that tag is current: on HEAD, or
   with only ReleaseIt's own commits after it (dates, version bumps, re-pins).
   It looks at nothing but the tag, which is local, never pushed, and one for
   the whole repository. After simplifying, move it with
   `git tag -f simplified HEAD`. `release --rc --mark-simplified` goes on
   without: it moves the tag to the candidate's commit itself.
3. **`release --release`**, once the release candidate is good. Requires the
   CHANGELOG entry to be dated and the pre-release to exist (with assets, if
   the project has build steps).
   The branch's files must be the ones the `-pre` tag was built from: a commit
   after the last pre-release is refused until the release candidate is re-cut,
   so what is released is what was built.
   Squash-merges the dev branch onto main as one commit (message: "Release
   vX.Y.Z" plus the CHANGELOG section), tags `vX.Y.Z` there, and retargets the
   pre-release onto that tag **in place** (`gh release edit --tag`): same
   release object, same assets, no rebuild, no re-upload. The `-pre` tag is
   deleted, the result verified.
   Stopped at any point, it is finished by running it again; until then the
   version does not count as released, and every other mode says so.
4. **`release --next [--version X.Y.Z]`**: from main, cut
   `dev-<next>` (default bump per config), bump the version file, run
   `after_bump`, insert a new `## [<next>] - <wip_marker>` section, commit,
   push, and move the local tag `simplified` there: the squash-merge left the
   old one outside the new branch's history. Commits made on the old branch after the release (`--next` was
   forgotten) are cherry-picked onto the new one and pushed with it. If that
   fails (a conflict, a merge commit), none of them is, and `--next` names the
   `git cherry-pick` to run by hand. Without
   `--version`, a version that is started already is left alone.
   If the checkout is listed in `~/Development/1-ProjectList/repositories.yaml`
   (`dir=` relative to `~/Development`), its `branch=` there is set to the new
   branch, and that file alone is committed and pushed (`RELEASEIT_PROJECT_LIST`
   names another file). A file with changes of its own is updated but not
   committed; any failure is only a warning.

Why a separate `-pre` tag: pre-releases are re-cut many times per version, but
the real tag must be created exactly once, on the release commit on main.
Letting `gh release create` auto-create the real tag on the current commit is
how one project once ended up with a version tag on the previous release's
commit.

Known quirk: since promotion keeps the assets, a binary that embeds a
`git describe` build id still says `vX.Y.Z-pre`.

## `release.yaml`

Only `name` and `version` are required. Full reference with defaults:

```yaml
name: MyApp                      # used in titles, DMG names
main_branch: main

version:
  preset: cargo                  # xcode | cargo | cmake | regex
  file: Cargo.toml               # default per preset (Cargo.toml, CMakeLists.txt); required for xcode/regex
  regex: '...'                   # preset regex only: capture group 1 is the version

changelog:
  file: CHANGELOG.md
  wip_marker: work in progress   # open header: "## [X.Y.Z] - work in progress"
  insert_next: top               # top (after the first line) | after-unreleased
  compare_links: https://github.com/me/repo   # optional, after-unreleased only

next:
  bump: minor                    # major | minor | patch
  branch: dev-{version}
  after_bump: []                 # shell commands, e.g. ["cargo check --quiet"]
  extra_files: []                # committed with the bump, e.g. [Cargo.lock]

checks: []                       # shell commands run before a pre-release and in --build-only

release:
  publish: github                # github | none: a release is only its tag, see below
  title: "{name} {version}"      # pre-releases append " (pre-release)"
  notes_suffix: ""               # appended to GitHub release notes (not to the commit)
  commit_trailer: ""             # appended to the squash commit, e.g. "[skip ci]"
  extra_assets:                  # zipped from the working tree at pre-release time
    - { zip: examples/, as: MyApp-examples.zip }
  post_release: []               # shell commands run after release, --rc and --release, see below
  install:                       # installs the build on this Mac after release and --rc, see below
    apps: true                   # the .app of every .dmg asset
    apps_dir: /Applications
    extensions: true             # every .vsix asset into VS Code
    binaries:                    # command-line tools, from an archive asset (or the asset itself)
      - { asset: "myapp-macos-*.tar.gz", path: myapp-macos/bin/myapp }
    bin_dir: ~/.local/bin

build: []                        # build steps, see below

appstore:                        # optional; see "iOS / App Store"
  worktree: appstore
  bundle_id: com.example.myapp
  export_options: bin/AppStoreExportOptions.plist
  project: MyApp.xcodeproj       # default: the xcode-dmg step's
  scheme: MyApp                  # default: the xcode-dmg step's
  build_dir: build/release-ios
  screenshot_max_age_days: 60
  locale: en-US
  notes_forbidden: [Windows, Linux]  # words the App Store notes must not contain
```

Version presets: `xcode` reads the first `MARKETING_VERSION` and `--next`
bumps every occurrence equal to the current version (so test targets at `1.0`
are left alone) and resets every numeric `CURRENT_PROJECT_VERSION` (the build
number) to `0`; `cargo` the first `^version = "…"`; `cmake`
`set(APP_VERSION "…")`.

`publish: none` makes no GitHub releases, for a project installed from its
source (ReleaseIt itself is one). The cycle stays the same: `release` and
`--rc` run the checks and push the `vX.Y.Z-pre` tag, `--release` squash-merges
and pushes the tag `vX.Y.Z`, which is then the release; the CHANGELOG has the
notes. None of these calls `gh`. `build`, `extra_assets` and `appstore` need a
GitHub release and are refused with it, and no other project can pin such a
one: pins read GitHub releases.

`post_release` commands run from the repository root as the last thing a
successful `release`, `release --rc` or `release --release` does, not in
`--build-only`, `--next`, `--reopen` or `release ios`. `--release` doesn't
build, so a command that uses build output finds the last build there, normally
the release candidate. If a command fails, `release` reports it and exits with
an error, but the release stays published.

`install`: once `release` or `release --rc` has published the pre-release,
the build is installed on the Mac that ran it, from this build's assets: the
files this run built or collected from CI. The `.app` of every
`.dmg` asset goes into `apps_dir`, the app a later download of the DMG would
give; it must pass `codesign --verify` and Gatekeeper (`spctl`), a running copy
is quit first and started again afterwards (the app must be gone within 10
s; macOS's answer to the quit request is not taken into account, since Qt apps
answer "user canceled" and quit right after). Every `.vsix` asset goes into
VS Code (`code --install-extension … --force`, so a re-cut pre-release of the
same version replaces it; the `code` command must be on the PATH). Each
`binaries` entry names one asset (`*` matches any run of characters) and, for a `.tar.gz`, `.tgz`,
`.tar` or `.zip`, the binary's `path` inside it; it is installed into `bin_dir`
under its own name. `--release` builds nothing and installs nothing, nor do
`--build-only` and `--dry-run` (which lists the installs in the build plan).
`apps: false` turns the DMG install off, `extensions: false` the VS Code one.
An app, extension or binary that cannot be installed is a warning (`Warning: <asset> was not installed on this Mac: …`,
then how many were not), not an error: the release is published, the other
assets are still installed, `post_release` runs, and `release` ends
successfully.

### Build steps

`build:` is a list. A pre-release starts every CI step first, runs the local
steps while CI builds, then waits for CI and publishes everything in one go.
If any step fails, nothing is published.

| kind | where | what |
|---|---|---|
| `commands` | local | `run:` shell commands, then upload files matching `assets:` globs |
| `xcode-dmg` | local | Xcode archive (arm64) → Developer ID export → DMG (create-dmg) → codesign → notarize + staple (not in `--build-only`) |
| `github-dispatch` | CI | `gh workflow run <workflow> --ref vX.Y.Z-pre`, wait, download the run's artifacts, copy each to its asset name (`as:`; default: the file's own name) |

GitHub starts no build by itself: a workflow has `workflow_dispatch` as its only
trigger and no publish job. (`kind: github-tag-push`, for a workflow started by
the `-pre` tag's push, is gone and refused.)

```yaml
build:
  - kind: xcode-dmg
    project: MyApp.xcodeproj
    scheme: MyApp
    app_name: MyApp              # default: scheme
    export_options: bin/ExportOptions.plist   # method developer-id
    build_dir: build/release
    notary_profile: notarytool   # env NOTARYTOOL_PROFILE overrides
  - kind: github-dispatch
    workflow: build.yml
    artifacts:
      - { artifact: myapp-linux-x86_64, file: "MyApp-*.AppImage", as: MyApp-linux-x86_64.AppImage, executable: true }
  - kind: commands
    run: ["./gradlew clean buildPlugin"]
    assets: ["build/distributions/*.zip"]
```

When a CI run fails, `release` re-runs its failed jobs (`gh run rerun
--failed`; the jobs that passed keep their artifacts) up to `reruns` times
(default 2), so a download that
failed for a moment does not cost the whole run. A cancelled run is never
re-run, and neither is one that failed in a step running the project's own
code: a build or test failure would only fail again. Those steps are named by
`no_rerun_steps`, glob patterns matched against the step names with case
ignored (default `["build*", "test*", "*test", "*tests"]`; `[]` re-runs
every failure):

```yaml
  - kind: github-dispatch
    workflow: build.yml
    no_rerun_steps: ["build*", "test*", "*tests", "lint"]
    artifacts: [...]
```

A job that failed outside any step (a runner that went away) or timed out is
re-run.

A `github-dispatch` workflow must already exist on the main branch: GitHub
only dispatches workflows whose file is on the default branch. `release`
checks this before pushing the `-pre` tag. A new workflow therefore goes to
main once by hand (then merge main back into the dev branch).

`xcode-dmg` signs with `$SIGN_IDENTITY` or the first "Developer ID
Application" identity in the keychain. Notarization credentials are stored
once with:

```sh
xcrun notarytool store-credentials notarytool \
  --apple-id "you@example.com" --team-id <TEAMID> --password "<app-specific-password>"
```

If create-dmg fails with error -1743, grant your terminal app *Automation →
Finder* in System Settings → Privacy & Security; `release` waits and retries.

## Windows, checked on the Mac

`release winscan` reads the C++ and Rust files that git knows, in the whole repository, and exits 1 when it finds
something new. It needs no Windows and no `release.yaml`; as a line in `checks:` it stops a pre-release before CI starts.

| It finds | Instead |
|---|---|
| in a test: a path spelled out, or joined as text, and compared with what a program shows | the function that makes the shown form, or a comparison of paths |
| C++: `string()` of a path: it has `\`, is in Windows' code page and throws at a character that one lacks | `generic_u8string()` |
| C++, not in tests: text that becomes a path, or a file opened by it | a path made of `char8_t` text |
| C++: a file opened without `std::ios::binary` | with it |
| no `* text=auto eol=lf` in `.gitattributes` | add it: a checkout on Windows gets CR LF otherwise |

It knows patterns, not the languages. A line that is right as it is says why, on it or above it:
`// windows: ok, <why>`. Code between `#ifdef Q_OS_WIN` or `_WIN32` and its `#endif` is left out, as are `vendor/` and
`external/`.

`release winscan --baseline` accepts everything it finds now, in `.winscan-baseline`, for a repository that has much of
it. Moved lines stay accepted; changed and new ones are reported.

## Several products in one repository

A repository that holds several products, each released on its own
(for example `products/calc-u-59/` and `products/calc-u-1600/`), gives each
product directory its own `release.yaml` and runs `release -C <dir>`. When
`<dir>` holds a `release.yaml`, it is the project root: the config, the
version file, the CHANGELOG, build commands, extra assets and the App Store
worktree are taken relative to it; git and `gh` still work on the whole
repository. Three keys make the products' releases independent:

```yaml
name: Calc-U-59
tag_prefix: calc-u-59-            # tags calc-u-59-v3.0.0, calc-u-59-v3.0.0-pre
branching: trunk                  # no dev branches, no squash
maintenance_branches: ["calc-u-59/*.x"]
release:
  latest: false                   # GitHub's "Latest" never points at one product
```

With `branching: trunk`:
- `release`, `--rc` and `--reopen` run on `main` (or a maintenance branch);
  `--rc` commits the CHANGELOG date there.
- `--release` merges nothing: it puts the real tag on the commit of the
  `-pre` tag, the commit the pre-release was built from, even if `main` has
  moved on since (another product's work), then retargets the GitHub release
  as usual.
- `--next` cuts no branch: it bumps the version on the branch it runs on and
  commits "Bump <name> version to X.Y.Z". The tag `simplified` moves along only
  if it was current: otherwise commits after it, maybe another product's, are
  still to be simplified.
- A patch of an older version runs on a maintenance branch cut from its
  release tag (`git switch -c calc-u-59/2.4.x calc-u-59-v2.4.0`).

`branching: dev` (the default) is the cycle described above, unchanged.

## How it stands: `release status`

`release status` reports on one project, `release train status` first on the
whole train and then on every member in train order. Both only read (they fetch
branches and tags) and take no mode option.

```
sde 1.1.0  (/…/Sharp-Data-Exchange)
  git        clean, pushed
  release    not in sync: 3 files changed since v1.1.0-pre (on GitHub: pre-release v1.1.0-pre)
  upstream   cuasm v1.1.0-pre: needs a pre-release first (4 files changed since v1.1.0-pre)
             waits for cuasm: pre-release it first
  simplified 5 commit(s) behind
  next       ok: 1.1.0 is in progress on 'dev-1.1.0'
```

- **git**: the repository: uncommitted, unpushed or missing commits, a branch
  no release is made from, a main that is ahead.
- **release**: released, release candidate, pre-release, or not in sync:
  something was changed (committed, uncommitted, or on origin and not pulled)
  that is not in the (pre-)release on GitHub. Files of another product in the
  same repository do not count.
- **upstream**: for each pin whether its upstream needs a (pre-)release first,
  the pin is to be renewed, or all is well; the last line says whether the
  project can be released on its own now. The upstreams' checkouts are found
  through the train file; without one, their GitHub releases decide. An
  upstream can be released by itself or with the train.
- **simplified**: `ok` when the local tag `simplified` is current, else how many
  commits it is behind (ReleaseIt's own do not count), or that it is missing or
  not in the branch's history. Only a release candidate needs it, so it does not
  change the exit code.
- **next**: whether version and branch are right: released and unchanged since,
  or a version under way on its branch. `NOT OK` when a released version was
  changed (`release --next` was forgotten), origin has a later dev branch, or
  branch and version do not match.

The exit code is 0 when `release` or `release train` could start, also when
there is something to pre-release or an upstream to wait for. It is 1 when
something is not in order (after the full report), or when the status cannot be
read, e.g. because of a broken `release.yaml`.

## Pins and the release train

A project built against another project's release says so in `pins:`, one
entry per upstream:

```yaml
pins:
  - name: cuasm
    repo: tinue/Calc-U-Asm            # the upstream's GitHub releases
    tag_prefix: ""                    # the upstream's tag_prefix
    remote: https://github.com/tinue/Calc-U-Asm.git   # its tags (this is the default)
    read: { file: install.sh, regex: '^CUASM_RELEASE=(\S+)' }   # group 1: the pinned tag
    update: tools/pin-cuasm.sh {tag} {commit}
    files: [install.sh]
```

`read` may also say where the pin records the commit it pinned:
`commit: <regex>` (group 1: the commit), in `commit_file` (default: `file`),
e.g. `commit: 'Calc-U-Asm\?tag=[^#]+#([0-9a-f]+)'` with `commit_file: Cargo.lock`.
A `-pre` tag moves whenever its pre-release is re-cut; with the commit,
ReleaseIt knows whether the pin still names the build the tag names now.

**Pinning the build.** A pin names a tag, and a release has another tag than its
pre-release (with dev branches also another commit), so each promotion changes
the pin and what is built on it. With `by: build` the pin names what was built
instead, and stays right when that is released:

```yaml
pins:
  - name: cuasm
    repo: tinue/Calc-U-Asm
    by: build                         # default: tag
    read:
      file: install.sh
      regex: '(?m)^CUASM_RELEASE=(\S+)'         # the version's final tag, only a label
      commit: '(?m)^CUASM_COMMIT=(\S+)'         # required
      assets: '(?m)^CUASM_\w*SHA256\w*=(\S+)'   # every match: the SHA-256 of an asset it uses
    update: tools/pin-cuasm.sh {tag} {commit} {from}
    files: [install.sh]
```

- `{tag}` is the final tag (`v1.2.0`), also when `v1.2.0-pre` is pinned. The
  pin writes it down and never fetches by it. `{from}` is the tag the release has
  right now, for reading its assets; `{commit}` is that tag's commit.
- Fetch an asset by its ID (the number at the end of `apiUrl` in
  `gh release view --json assets`), which the promotion keeps:
  `https://api.github.com/repos/<repo>/releases/assets/<id>` with the header
  `Accept: application/octet-stream`. Check its SHA-256.
- The pin is current when its version's release (the pre-release, until there is
  one) was built from `commit` and has every asset in `assets`. Leave `assets`
  (and `assets_file`, default `file`) out if the project uses only the source.
- **Keep the upstream's dev branches.** The pinned commit is on one of them, not on
  main, and nothing else keeps it once the `-pre` tag is gone.

ReleaseIt records the commit a release was built from in its notes, invisibly.
For a release without it (made before ReleaseIt 0.9.0) its tag's commit counts.

- **`release pins`** lists each pin with the upstream's newest release and
  pre-release, flagged `PRE` (pinned to a `-pre`), `MOVED` (that `-pre` was
  re-cut since: the pinned commit is not its tag's any more; `by: build`: the
  release is another build than the pinned one), `GONE` (no such
  tag on the remote) or `STALE` (a newer release exists).
- **`release pin NAME [TAG]`** runs `update` with `{tag}` and `{commit}` (the
  tag's commit on `remote`, 40 or 64 hex digits for a SHA-256 repository).
  The command writes the pin and verifies what it pinned (digests, lock
  files), exiting non-zero on a mismatch. The change must stay within `files`
  and `read` must then name the tag (and, with `read.commit`, the commit); it
  is committed as "Pin NAME to TAG" and pushed. The working tree must be
  clean. A pin already naming the tag is left alone, unless the tag is a
  `-pre` that moved (or, without `read.commit`, might have): then `update`
  runs again, and when it changes nothing, nothing is committed.
- **Guards:** `--rc` and `--release` refuse while a pin names a `-pre` tag (it
  moves while re-cut and is deleted at promotion) or a tag the remote does not
  have, or `by: build` another build than the released one; a plain `release` warns. Only `release train --rc` may make a candidate
  on its upstreams' candidates. `release pin` warns when it pins a `-pre` and
  the pin has no `read.commit`.

Projects that pin each other are released in order by **`release train`**,
from a `release-train.yaml`:

```yaml
groups:                             # names for sets of members, for --only, --skip, --pin-only
  emulators: [calc-u-1600, calc-u-1403]
members:
  - { name: cuasm, path: ../Calc-U-Asm }
  - { name: sde, path: ../../sharp/common/Sharp-Data-Exchange }
  - { name: calc-u-1600, path: products/calc-u-1600 }   # a product directory
  - { name: calc-u-1403, path: products/calc-u-1403 }
  - name: site                      # no release of its own
    path: ../Calc-U-Site
    release: false
    pins: [ … ]                     # as in release.yaml
```

The file is the one of `-f FILE`; else a `release-train.yaml` in the directory
or above it, up to the repository's top; else the one the project's `release.yaml` names, relative to itself:

```yaml
train: ../Calc-U/release-train.yaml   # must list this project
```

A pin's upstream is the member whose origin is `repo` (or `remote`) and whose
`tag_prefix` matches; it goes first. Pins to projects outside the train are
left alone; a cycle is an error naming its members.

The options are the single project's, for every member the train works on,
upstreams first:

| | |
|---|---|
| `release train` | pre-releases; each pin to a member goes to its `-pre`, at the commit the tag names now |
| `release train --rc` | release candidates, pinned the same way |
| `release train --release` | the candidates released: pins by tag go to the upstreams' releases, which builds the candidate again; then promoted |
| `release train --next` | the next version of those that are released |
| `release train --local` | built from their checkouts |
| `release train status` | how the train and each member stand ([below](#how-it-stands-release-status)) |

A downstream that pins a member in the train by tag is therefore built twice, as
the candidate and on the final pins. One that pins it `by: build` is built once:
its candidate names the upstream's candidate, which is what gets released. It is
built again only if the upstream was, after that. Either way no release ever
names a `-pre`, and what is released is what was built.

`--from M` starts at a member, `--only M…` and `--skip M…` choose some,
`--pin-only M…` re-pins members (commit, push) and releases none of them. All
take member names, all but `--from` also group names.

**Where it starts is where it ends.** The train runs up to the product it is
started in (its directory, below it, or `-C DIR`):

- it **works on** that product and what it is built on, directly or through others,
  upstreams first;
- every other member that pins one of these **gets the pin** and stays as it is:
  no build, no release;
- what comes after that is not touched.

With cuasm ← sde ← the emulators, and cuasm ← sdk:

| started in | works on | only pins |
|---|---|---|
| cuasm | cuasm | sde, sdk |
| sde | cuasm, sde | sdk, calc-u-1600, calc-u-1403 |
| sdk | cuasm, sdk | sde |
| calc-u-1403 | cuasm, sde, calc-u-1403 | sdk, calc-u-1600 |

A pin is made right after the last upstream the train works on, before the next
product is built. A product that is released already, by the train or by hand,
still hands on its pins: they are then all that is left to do for it. A member on
dev branches that is released needs its next version before it can take a pin;
until then the train does not start.

`--next` and `--local` only concern the members the train works on: to build an
emulator against a changed cuasm, start `--local` in that emulator. `--from`,
`--only`, `--skip` and `--pin-only` choose among the members the train reaches;
to name another one is an error (except for `--skip`). `release train status` always shows the full
train, wherever it is called.

Started outside its products (above them, in a project it does not list, in a
member without releases) the train refuses, except for `status`.

**The plan.** Before it changes anything the train reads all members it reaches
and decides what each does. `--dry-run` prints that plan. Members that are released or
empty, or whose build is finished and current, are skipped. It does not start,
and lists every problem at once, when

- a member that takes part is not clean and pushed, is on the wrong branch, or
  main cannot be fast-forwarded to it;
- origin has a newer dev branch than the one checked out;
- a released or empty member has something new to take: an upstream in this
  train, an upstream that needs a new version itself, or a release newer than
  its pin. It needs a version with release notes, and those are for a person to
  write: the message has the commands and the line to add. `--skip M` leaves it
  on its last release, and the train says who misses what;
- files of a released member changed since its release: `--next` was forgotten
  (changes to files shared by several products are a warning);
- `--release`: a member has no finished candidate of what it is now. Only a
  re-pin by an earlier, stopped `--release` may have changed it;
- `--rc`, `--release`: a pin to a project outside the train is a `-pre`, or its tag is gone;
- `--rc`, `--release`: the tag `simplified` of a member that is built is not
  current. `--mark-simplified` moves the tags instead, as for one project;
- a pin would name a `-pre` and has no `read.commit`;
- a member's `--release` was interrupted (`train --release` finishes it).

It asks before each member (`-y` answers yes). After a failure, run the same
command again in the same directory: everything is read from the repositories,
so it goes on where it stopped. After `--release` it asks once whether to start
the next versions; under `-y` it only names the command.

A `release: false` member is never changed: after `--release` the train prints
its pins' update commands, to be run within its own publishing procedure (a
website that publishes on push).

**Building locally.** `release train --local` builds the checkouts of the
product it is started in and of what that is built on, as they are, whatever
their state, to try a change in an upstream with its downstreams before any
release. Per member: each pin's `local` command, with
`{path}` the upstream member's absolute path (pins to projects outside the train
have none), then the member's `local_build` commands, all from its root. It
changes nothing in git or on GitHub and does not ask; the first failing command
stops it, and the summary lists each member's HEAD and whether it is dirty. At
the end it names the members a pre-release train would stop for. `--check`
first requires the selected members to have no uncommitted changes, `--strict`
also that they are pushed and not behind.

`release --local` does the same for one project: against its upstreams'
checkouts, found through the train file, which it lists but does not build.

  ```yaml
  pins:
    - name: cuasm
      # … as above
      local: tools/pin-cuasm.sh --local {path}   # point at the checkout
  local_build: [tools/build-local.sh]            # then build against it
  ```

  The commands write only git-ignored files (a `target/` directory, a local
  build directory): a pin's files stay as they are, so a local build never
  reaches a commit or a release.

## iOS / App Store

With an `appstore:` section, every macOS pre-release also converts the
CHANGELOG section to App Store plain text, shows it for confirmation, and
commits it as `whatsnew.txt` in the `appstore` worktree, a checkout of an
orphan branch holding the store metadata:

```
appstore/
  metadata/description.txt  keywords.txt  support_url.txt  privacy_url.txt  marketing_url.txt
  screenshots/iphone-NN-*.png (1320×2868)  ipad-NN-*.png (2752×2064)
              iphoneduo-NN-*.png (iPhone Duo: 1398×2034 outer or 2007×2853 inner, either orientation)
  whatsnew.txt
```

One-time setup per clone: `git worktree add appstore appstore`.

A CHANGELOG line can be limited to one set of notes with an HTML comment,
which doesn't show where GitHub renders the markdown:

```markdown
- **Windows** New desktop app for Windows. <!-- appstore: skip -->
- **iPad** Wording only for the App Store. <!-- appstore: only -->
```

`skip` lines go only into the GitHub release notes and the squash-merge
message, `only` lines only into `whatsnew.txt`; unmarked lines go into both.
A `### ` heading left without lines is dropped, and an unknown marker is an
error. If the App Store text still contains a word from
`appstore.notes_forbidden`, `release` stops and lists the lines (`--dry-run`
warns), and `release ios --release` checks `whatsnew.txt` again before
uploading it.

- `release ios` archives for iOS, exports the IPA, validates it
  (`SKIP_VALIDATE=1` skips) and uploads it to TestFlight. Requires a macOS
  GitHub release (`vX.Y.Z-pre` or `vX.Y.Z`) for the same version, so both
  platforms ship from the same code.
- `release ios --release` checks the metadata and screenshots, verifies that
  the processed build in App Store Connect has the local
  `CURRENT_PROJECT_VERSION`, creates or finds the App Store version, uploads
  description, keywords, URLs, What's New and screenshots, and attaches the
  build. Submitting for review stays manual.
- `release ios --build-only` only builds the IPA.

App Store Connect API key (once): App Store Connect → Users and Access →
Integrations → App Store Connect API → new key with the "App Manager" role;
put `AuthKey_<KEYID>.p8` into `~/.appstoreconnect/private_keys/` and export
`APP_STORE_API_KEY_ID` and `APP_STORE_API_ISSUER_ID`.

## Signing certificates for CI: `renew-certs`

A second tool, `renew-certs`, rotates the Developer ID certificates that CI
workflows sign and notarize with. Certificates from Apple's G2 Developer ID
Sub-CA are valid only about 13 months, and the original Sub-CA (with every
certificate it issued) expires on 2027-02-01, so this is a yearly chore.

Creating the certificates stays manual: Apple only issues Developer ID
certificates to the Account Holder in the developer portal. `renew-certs
guide` lists the steps. Use the portal with the **G2 Sub-CA**, not Xcode's
Manage Certificates, which issued certificates from the original Sub-CA as
late as October 2026. Everything after that is automated.

It runs in a project's repository root, like `release` (`-C DIR` works too),
and takes its settings from a `certs:` section in that project's
`release.yaml`:

```yaml
certs:
  team_id: ABCDE12345        # the certificate subject's OU must match
  # min_days: 30             # refuse / flag certificates expiring sooner
  # secrets:                 # these are the defaults
  #   application: APPLE_CERT_APPLICATION_P12_BASE64
  #   installer:   APPLE_CERT_INSTALLER_P12_BASE64
  #   password:    APPLE_CERT_P12_PASSWORD
```

- `renew-certs guide` explains the portal steps and offers to open Keychain
  Access and the portal.
- `renew-certs status` lists the Developer ID identities in the keychain
  (SHA-1, G2 or old CA, expiry, whether 1Password has a backup) and what the
  repo's CI has. It exits with 1 when a CI certificate expires within
  `min_days` or isn't recorded yet.
- `renew-certs apply` picks the latest G2 identity of each type from the
  keychain and exports both under a new random password (macOS asks for
  the keychain password twice per certificate, so four times). It then checks the type, team, G2 issuer,
  remaining validity and that each doesn't expire earlier than what CI has
  (`--force` overrides). After a confirmation it sets the two `.p12` secrets
  and the password secret, records `…_SHA1`/`…_EXPIRES` repo variables for
  `status`, and offers to delete the superseded identities from the
  keychain. Run it once in every project with a `certs:` section; the
  certificates stay in the keychain, so the same pair serves every project.
- `renew-certs backup` stores each current identity in 1Password: one
  *Password* item per certificate in the **Private** vault, tagged
  `renew-certs` and titled like `developer-id-application-2027-11-20-47c2819d`
  (type, expiry, SHA-1). 1Password generates the item's password; the `.p12`
  encrypted with it is attached; the export asks for the keychain password
  twice per certificate, as in `apply`. Items that already have their `.p12`
  are skipped, so it can simply be re-run. `apply` reminds you to run it.

The password for CI exists only in memory and in the repo secret: nothing
needs it later, because a lost or broken secret is replaced by running
`apply` again, which exports afresh. Passwords reach openssl, `gh` and `op`
through the environment, stdin or `op`'s own generator, never a command
line. What can't be recreated is the private key in the keychain; that's
what `backup` is for. To restore on another Mac, download the `.p12` from
the 1Password item, double-click it, enter the item's password, then run
`apply`. `--keychain FILE` works on another keychain, and `--dry-run` stops
after the checks.

## Examples

`examples/` has the configurations of the projects using this tool, from a
pure CI build with platform artifacts (Calc-U-1600) to a local macOS +
App Store setup (Calc-U-59).

## Development

```sh
cargo test     # unit tests + tests/lifecycle.rs (temp git repos, fake gh on PATH)
               # + tests/renew_certs.rs (fake gh, throwaway keychain, test certs)
cargo clippy --all-targets
```

## License

Copyright (C) 2026 Martin Erzberger. Licensed under the
[GNU General Public License, version 3](LICENSE) (GPLv3).
