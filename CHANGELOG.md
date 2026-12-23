# Changelog

## [1.2.0] - work in progress

## [1.1.0] - 2026-12-23

- **`release --next` brings over commits made after the release** (`--next` was forgotten): it cherry-picks them onto the new branch instead of only naming the command. If that fails, such as on a conflict, none is picked and it names the command as before.
- **`release winscan`** also finds, outside tests, text that becomes a path and files opened by such text: Windows reads it in its code page, not as UTF-8. `string()` of something that is no path is no longer reported.

## [1.0.0] - 2026-12-21

- **`release winscan`** finds C++ and Rust code that is likely to break on Windows, in under a second and without Windows: paths spelled out in tests, native paths, files opened as text, no `eol=lf` in `.gitattributes`. Meant as a line in `checks:`. A line that is right says `// windows: ok, <why>`; `--baseline` accepts what an existing repository has.
- **`release.publish: none`** releases without GitHub releases: the tag on origin is the release, the CHANGELOG has its notes. For projects installed from source; the default stays `github`.
- **ReleaseIt itself is no longer published on GitHub**, from this version on: only tagged. `./install.sh` installs it, as before.

## [0.9.0] - 2026-12-18

- **Pins can name the build instead of the tag**: `by: build` in a pin. It records the commit and the SHA-256 of the assets it uses, which stay the same when the upstream's candidate is released. `release train --release` then re-pins and builds nothing, it only promotes. A pin to a candidate that was built again since is still re-pinned and its product rebuilt. Pins by tag work as before, and both kinds mix.
  - `read.assets` (and `assets_file`) finds the SHA-256s. The `update` command gets `{from}`, the tag the release has right now; `{tag}` is the final one.
  - Keep the upstream's dev branches: the pinned commit is on one of them.
- **A release keeps the commit it was built from** in its notes, invisibly, as its pre-release did. `--release` warns when that commit is not on the pushed dev branch.

## [0.8.0] - 2026-12-18

- **The train runs up to the product it is started in**, for every product, not only those at its end: it works on that one and what it is built on. Other members that pin one of these only get the pin, right after that upstream; what comes after them is not touched. `--next` and `--local` work on the same products. `release train status` always shows the full train.
- **`pin_only:` in `release-train.yaml` is gone**: this follows from the pins. Remove it; a file that still has it is refused.
- **`release train` refuses to start outside its products**, such as above them or in a member without releases, also with `-f`. `--from`, `--only` and `--pin-only` refuse a member the train does not reach.

## [0.7.0] - 2026-12-18

- **`release status` shows the tag `simplified`**: `ok`, or how many commits it is behind; `release train status` does so for every member. It does not change the exit code.
- **The train releases a product at its end only when started there**: members (or groups) in the new `pin_only:` of `release-train.yaml` are only re-pinned, except the one the train is started in (its directory, or `-C`). `--next` and `--local` leave the others alone.
- **`release train` refuses to start in a project that is not in the train**, instead of releasing the others.

## [0.6.0] - 2026-12-18

- **The release train takes the single product's options**: `release train` makes pre-releases, `--rc` release candidates, `--release` releases them, `--next` starts the next versions, `--local` builds the checkouts. `train run` and `train local` are gone and name their new forms.
  - `train --rc` pins each candidate to its upstreams' candidates (`-pre`); `train --release` wants a finished candidate of every member, re-pins to the releases, builds again and releases.
  - The train decides everything before it changes anything, and reports all problems at once. `--dry-run` shows the same plan. After a failure the same command goes on where it stopped.
  - A released or empty member below something new is reported with the steps to take. The train no longer runs `--next` by itself, nor does it stop halfway for release notes.
  - Files changed after a release, with `--next` forgotten, are an error instead of being left out silently.
  - The summary names the members, also the skipped ones.
- **`release status`**: how a project stands: git, its (pre-)release and what is not in it, whether an upstream needs a (pre-)release first or it can be released on its own, and whether version and branch are right. `release train status` reports the same for every member, after a verdict on the whole train. Exit code 1 when something is not in order.
- **The train starts anywhere**: `release-train.yaml` is looked for in the directory and above it, then through the new `train:` in `release.yaml`.
- **`release --local`**: one project built here against the checkouts of what it pins.
- **GitHub builds are dispatched only**: `kind: github-tag-push` is gone; such a project is refused before its tag is pushed. Its workflow becomes `workflow_dispatch` without a publish job, and the step `github-dispatch`. An artifact without `as:` keeps its file name.
- **A pre-release counts when it is finished**: the last step records the built commit in its notes, invisibly. `release` on a finished, unchanged one does nothing; on an unfinished one it goes on with the CI run there is (re-running its failed jobs), or starts one. Pre-releases made before this version count as unfinished once.
- **An interrupted `--release` is finished by running it again**, wherever it stopped. It always ends on the dev branch.
- **What does not apply is skipped**: `release`, `--rc`, `--release` and `--next` on a version that is released, has no release notes yet or is already started say so, change nothing and exit 0. `--next` checks before it switches branches, and names commits made after the release that stay on the old branch.
- **No login is not "no release"**: `release` stops when GitHub does not answer, instead of taking it as "there is no such release".
- **Pins by commit**: `read.commit` (and `read.commit_file`) says where a pin records the commit it pinned. A re-cut `-pre` moves its tag: `release pins` flags such a pin `MOVED`, and `release pin` re-pins the same tag at its new commit. The train refuses to pin a `-pre` without it; `release pin` warns.
- **A release candidate wants simplified code**: `release --rc` refuses unless the local tag `simplified` is current: on HEAD, or with only ReleaseIt's own commits after it. `--mark-simplified` moves the tag there instead. `release --next` moves it to the start of the new version. `release train --rc` and `--release` check every member they build before they start, and take the same option.

## [0.5.0] - 2026-12-16

- **ReleaseIt installs itself**: after `release`, `--rc` and `--release`, ReleaseIt's own release runs `./install.sh`, so `release` on PATH is always the version just released.

## [0.4.1] - 2026-12-16

- **Pins**: `pins:` in `release.yaml` names the releases of other projects a project is built against. `release pins` shows them against their upstreams' releases (`PRE`, `GONE`, `STALE`); `release pin NAME [TAG]` re-pins one with the pin's own verifying `update` command (given the tag and its commit, 40 or 64 hex digits), commits only the pin's files and pushes.
- **No release against a pre-release**: `release --rc` and `release --release` refuse while a pin names a `-pre` tag or a tag that is gone; a plain `release` warns.
- **What is released is what was built**: `release --release` refuses a dev branch whose files differ from the `-pre` tag's, until the release candidate is re-cut.
- **`release train status|run`**: the projects of a `release-train.yaml`, in the order of their pins: re-pinned, release candidate and release, one after the other, resumable.
- **Train groups and `--pin-only`**: `groups:` in `release-train.yaml` names sets of members for `--only`, `--skip` and `--pin-only`; `--pin-only` re-pins members to what the train released and releases none of them.
- **`release train local`**: builds the train's members from their checkouts, upstreams first, with no git or GitHub: each pin's new `local` command gets the upstream's path, then the member's new `local_build` commands run. `--check` first requires every member to be clean, `--strict` also pushed.
- **VS Code extensions are installed too**: after `release` and `--rc`, every `.vsix` asset goes into VS Code (`code --install-extension --force`), like the DMG's app and the binaries; a failure is a warning. `release.install.extensions: false` turns it off.
- **`--next` updates the project list**: after cutting the new dev branch, `release --next` sets the repository's `branch=` in `~/Development/1-ProjectList/repositories.yaml`, commits that file alone and pushes; a failure is a warning, and a file with changes of its own is updated but not committed.
- **The train checks before it starts**: `release train run` refuses to start while a member it may release or re-pin has uncommitted changes, unpushed commits or is behind its upstream, and lists them all.

## [0.4.0] - 2026-12-05

- **One colon after an App Store category**: a CHANGELOG line written `- **Keys:** …` (the colon inside the bold) or `- **Keys**: …` becomes `• KEYS: …` in `whatsnew.txt`, not `• KEYS:: …`.

## [0.3.0] - 2026-12-02

- **A CI run GitHub can't report on yet is asked for again**: when `gh run watch` fails and GitHub doesn't show the run as finished (a 404 for a run it just started), `release` asks again for about 2 minutes instead of stopping.
- **`release --attach <run>`**: finishes a pre-release with a CI run started earlier, given by number or URL, for a `release` that stopped while waiting for CI: waits for the run, collects its artifacts, runs the local build steps and publishes, without moving the `-pre` tag or dispatching again. The run must have built the commit the `-pre` tag points at.

## [0.2.0] - 2026-12-02

- **A dispatched CI run is waited on by its ID**: `github-dispatch` takes the run `gh workflow run` reports starting and watches that run, instead of looking it up by commit (a lookup GitHub can answer late, and one that could pick up an older run at the same commit). The lookup by commit remains for `github-tag-push` and for a `gh` that reports no run, and now waits up to 5 minutes instead of 60 s.

## [0.1.0] - 2026-12-02

- **First version**: one `release` command driven by `release.yaml`, replacing the per-project `bin/release` scripts of Calc-U-59 (macOS + iOS), Calc-U-1600, SharpDataExchange and VolumePruner.
- **Release cycle**: `release` (pre-release under `vX.Y.Z-pre`), `--rc` (dates the CHANGELOG entry), `--reopen` (undoes `--rc`'s date), `--release` (squash-merge to main, retarget the pre-release onto `vX.Y.Z` in place), `--next` (cut the next dev branch, bump the version), `--build-only`, `--dry-run`.
- **Build steps**: `commands`, `xcode-dmg` (local Developer ID DMG with notarization), `github-dispatch` and `github-tag-push`, combinable; all assets go into one pre-release.
- **App Store**: `whatsnew.txt` generation during pre-releases, `release ios` for TestFlight and App Store Connect setup (metadata, screenshots, build).
- **iPhone Duo screenshots**: `release ios --release` uploads `iphoneduo-NN-*.png` as the `APP_IPHONE_DUO` set (outer 1398×2034 or inner 2007×2853 display, either orientation). Apple's API reference doesn't list the type yet, but the live API accepts it.
- **`renew-certs`**: a second tool that rotates the Developer ID certificates CI signs with. It exports the newest G2 identities from the keychain under a fresh random password, checks them, sets the `.p12` and password secrets of the project it runs in (configured by a `certs:` section in `release.yaml`), and records SHA-1 and expiry as repo variables; `status` reports what CI has and when it expires, and `backup` stores the identities in 1Password (Private vault).
- **A re-cut pre-release holds exactly the new build**: assets an earlier run uploaded under another name are removed, and only this build's assets are installed on this Mac.
- **Failed CI jobs re-run**: when a `github-dispatch` or `github-tag-push` run fails, its failed jobs are re-run (the passed ones keep their artifacts) up to `reruns` times (default 2) before the pre-release fails; a cancelled run is not re-run, nor one that failed in a build or test step (`no_rerun_steps`, glob patterns of step names; default `build*`, `test*`, `*test`, `*tests`), since that would only fail again.
- **`release.post_release`**: shell commands run after a successful `release`, `--rc` or `--release`, for example to install the built app.
- **Install on this Mac**: after `release` and `--rc`, the `.app` of every `.dmg` asset goes into `/Applications` (signature and Gatekeeper checked, a running copy quit and restarted; an asset that cannot be installed is a warning, the release still succeeds), and the binaries listed under `release.install.binaries` (an archive asset and the path inside) into `~/.local/bin`; assets only CI produced are downloaded from the pre-release.
- **Several products in one repository**: `release -C <product dir>` takes a `release.yaml` there as the project root; `tag_prefix` prefixes every tag, `branching: trunk` releases from main without dev branches or a squash (`--release` tags the pre-release's commit, `--next` bumps in place), `maintenance_branches` allows patch releases from branches such as `calc-u-59/2.4.x`, and `release.latest: false` keeps GitHub's "Latest" off.
- **App Store notes**: CHANGELOG lines marked `<!-- appstore: skip -->` stay out of `whatsnew.txt`, lines marked `<!-- appstore: only -->` out of the GitHub notes; `appstore.notes_forbidden` stops a release whose App Store notes still name a listed word (e.g. other platforms).
