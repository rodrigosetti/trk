# Development

For development: `cargo build`, `cargo test --workspace --locked`, `cargo lint`,
and `cargo fmt-check`. `cargo lint` runs
`cargo clippy --workspace --all-targets -- -D warnings`, rejecting compiler and
Clippy warnings in every workspace target, including tests and examples.
`cargo fmt-check` runs `cargo fmt --all -- --check`; use `cargo fmt --all` to fix
formatting before committing.
Keep build outputs local to each issue worktree; do not point `CARGO_TARGET_DIR`
or `--target-dir` at the primary checkout. Seed-dependent tests materialize the
installer's embedded defaults in temporary directories, so their binaries also
work after the checkout they were compiled in has been removed.

For pushes and pull requests, CI runs the workspace tests, lint and web console
checks on `ubuntu-latest` only. The Rust matrix covers both the minimum
supported Rust version (MSRV), read from `workspace.package.rust-version` in
`Cargo.toml`, and current stable. The stable job also exercises the embedded
dashboard in Chrome using the newly built CLI and disposable tracker homes.
GitHub-hosted macOS runs are reserved for native release trials on `v*` tag
pushes and manual release runs.

### Rust safety and documentation

Every member inherits `[workspace.lints]`. Run `cargo lint` with stable and
the MSRV, and `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --locked --no-deps`.
Release builds check overflow too. Use checked arithmetic and fallible conversions
at storage, clock and OS boundaries. Preserve exact ID spellings, including
leading zeroes and imported keys; never infer authority from a path or ID alone.

`trk-app` and `trk-agent` forbid unsafe code. Prefer safe `std` or `rustix`
interfaces elsewhere. For unavoidable platform calls, expose a safe operation,
scope the lint exception to the boundary and document the safety of each block,
including descriptor ownership and concurrency assumptions. Keep test-only
assertion conveniences out of production code.

CI also runs the pure identity and model tests under Miri. With nightly and its
`miri` component installed, run:

```sh
cargo +nightly miri test --locked -p trk-core --lib -- model::tests:: identity::tests::
```

Keep that selection nonempty. Run the native workspace tests locally on macOS
when changing platform-sensitive behavior such as SQLite, subprocesses,
signals or terminals; routine CI runs those tests on Linux.

### Web console

Cargo embeds the checked-in HTML, CSS and compiled Svelte/TypeScript
module. To regenerate the module from the lockfile and verify an exact
byte match, use Node 24 or later:

```sh
cd web
npm ci --ignore-scripts
npm run build
npm run check
```

Commit `console.js` and `terminal-worker.js` with their sources. CI runs `check`
without regenerating them first. For the release trial, extract the native archive, then run
`npm run smoke -- /absolute/path/to/extracted/trk` from `web` with Chrome
installed (or set `CHROME` to a Chromium executable). The trial uses a
private tracker and browser, with Git but no Node or desktop opener on the
candidate's PATH. It performs real writes there, including a lost-response
retry and an edit racing the CLI. Inspect `target/console-{wide,small,create,stale}.png`
before release. To check pairing and writes in WebKit too, install it with
`npx playwright-core install webkit`
and rerun `npm run smoke -- /absolute/path/to/extracted/trk --webkit`.
For tailnet mode, run `npm run smoke -- /absolute/path/to/extracted/trk --tailscale`
with Chrome and OpenSSL. It runs the same operator and write scenarios
through a private CLI fixture and a loopback TLS proxy. It doesn't use a
real tailnet or verify device policy or certificate issuance.
Run `npm run smoke -- /absolute/path/to/trk --navigation` for the keyboard
navigation trial. It covers the Epics catalog, live counts, read-only browsing,
cross-repository graph paths, scoped epic progress, tag filters, sort and fold
controls, saved views and reconnect behavior without starting a worker or queue.
Inspect `target/console-{epics,graph}-{wide,small}.png`. To run only the
attention and permission cases, use `npm run smoke -- /absolute/path/to/trk
--attention`. This exercises live dashboard updates and substitutes the
browser's notification API; it does not display native prompts or alerts.
Run `TRK_TEST_BROWSER=1 cargo test -p trk-cli --test branch_gates dashboard_parallel_queue`
from the checkout root with Chrome and Python 3. It runs one finite pass in
independent Git fixtures with a local provider response. Inspect
`target/queue-{wide,narrow}.png` for the read-only scheduler and holder links.
Run `npm run smoke -- /absolute/path/to/trk --rex-launch` to preview, create
and reuse a project-named Rex session from Chrome against an isolated
launcher fixture. This mode requires Python 3 and does not use a live Rex
server or a real agent.
No Node toolchain is needed to build the Rust package or run it.

#### Terminal release check

Run the opt-in trial on a disposable host with Rex 1.0.1 (API 31),
`/usr/bin/python3`, Node and the web dependencies above. The embedded
decoder is libghostty-vt 1.1.0 small; a matching snapshot format name alone
does not establish compatibility. From the checkout root:

```sh
mkdir -p target
export TMPDIR="$PWD/target" PLAYWRIGHT_BROWSERS_PATH="$PWD/target/pw"
web/node_modules/.bin/playwright-core install chromium --only-shell
web/node_modules/.bin/playwright-core install webkit
cargo test -p trk-cli --test repositories server::writes::sessions::terminal -- --include-ignored --nocapture
```

Use a short checkout path for Unix sockets. Inspect
`target/terminal-{webkit,chromium}-{fullscreen,resized,restored}.png` for
fullscreen paint and restoration, and
`target/terminal-{attached,input,alternate,mobile}.png` for Chromium input
and layout. These trials use Playwright, not desktop Safari, a physical
device or an authenticated agent.

Before release, repeat with the extracted candidate in a disposable OS
account or VM, separate Rex.app/server and fresh tracker. Never attach to
production sessions. Record the candidate SHA, OS, client/server and agent
versions, browser/device and sanitized screenshots. Mark unavailable checks
as unverified, not passed.

1. With approved test accounts, launch OMP, Claude Code and Codex separately
   in a scratch checkout. Record each run, block, PID and selected tab.
   Open **Terminal** while output is arriving. Leave an unsent marker,
   switch to the same pane in Rex.app and back. Alternate sizes and edits.
   Check redraw, selection, history and continued output without tab changes,
   resize loops, duplicate keys or explicit handoff.
2. Check native shortcuts, multiline Unicode paste exactly once, and IME
   composition only on commit. Drop the connection mid-output. Reconnect,
   then restart just the test dashboard and pair again. Check the PID,
   retained markers and no input replay. Typing must not end a wait;
   a new authority generation must invalidate the old stream.
3. Repeat on a phone over [restricted private HTTPS](install-upgrade.md#private-https-with-tailscale),
   including rotation, software keyboard and touch scroll. Check expiry,
   denied access and use of the exact paired origin. Don't bypass consent,
   certificate checks or device policy.

### Dependency checks

Separate CI jobs check formatting with stable Rust and scan all dependency
features against RustSec advisories. To run the dependency check locally:

```sh
cargo install cargo-deny --locked
cargo deny --locked --all-features check advisories --warn unmaintained
```

Known vulnerabilities fail CI. Unmaintained-only advisories remain warnings:
they report maintenance risk, not a known vulnerability. This is an advisory
check, not a license policy check.

Rust dependency builds (including bundled SQLite) are cached by OS, toolchain,
and Cargo manifests/lockfile; only `main` runs save caches, while pull requests
can restore them. Third-party actions in all workflows use full commit SHAs.
Dependabot checks Cargo dependencies and GitHub Actions weekly; review and land
its update PRs to keep the lockfile and action pins current.

## Per-user tracker boundaries

`PER_USER_TRACKER_SPEC.md` in the source root is the approved design. Before and after
cutover, use the installed CLI for coordination and `cargo_bin("trk")` for
fixtures. Give each fixture its own `HOME`, absolute `TRK_HOME`, temporary
directory and Git roots under the issue worktree. Clear inherited tracker,
actor/run and launcher selection **in the child only**, then set fixture values.
Bound Git discovery with `GIT_CEILING_DIRECTORIES` when temporary directories
are inside a worktree. Do not initialize a tracker inside a fixture checkout.
Keep uninstalled fixtures empty to test that reads never bootstrap storage.
Never repoint a managed session. Follow the [human cutover runbook](install-upgrade.md#human-cutover-runbook).

### Contracts to keep in sync

| Boundary | Current owners and dependencies |
| --- | --- |
| Discovery and storage | `env::Location` resolves the installation independently of Git. Only explicit selectors or stored associations select a checkout. Legacy selectors fail; `import` handles historical databases offline. `show_snapshot` protects SQLite admission and `upgrade` guards user configuration replacement. |
| Catalog and prompts | `schema2`, core `config_v2` and agent `plan_prompt` retain user and optional primary-checkout graphs and declaring bundle identities. Exercise both filing defaults, including independent work inside a checkout with invalid configuration. Keep configuration targets separate from workspaces. |
| Launch identity | CLI `commands/{claims,agents,install/guided,upgrade/semantic}` and `run/schema2` distinguish invocation Git, selected primary, component cwd and session files. `launcher`, `rex`, `herdr`, `session`, `run_status` and core `run`, `rex`, `worker`, `wake` retain profile, destination, run, claim and generation bindings. `gates` inspects actual worktree metadata; `check/gate` and the branch handlers use pinned context, not current cwd. |
| Locks and cleanup | Queue, worker and GC reservations are installation-owned. Propagate `TRK_HOME` to children; use the recorded run, checkout and actual paths to establish ownership before removal. Test missing and changed identities. |
| IDs and clients | Keep exact string IDs and nullable repository data separate in CLI, JSON, browser and agent prompts. Check leading zeroes, `#ID` mentions, historical import lookup, `observe`, branch naming and gate bindings together. |

Edit `skills/trk/` and its references in source. Build the CLI, run its `install`
in an isolated home and compare the resulting `.agents/skills/trk` tree with
the source. Do not edit a generated skill or refresh a live package for a test.
For dashboard changes, exercise the [browser workflows](#web-console).

### Offline import fixture matrix

Build disposable sources, not copies of a running installation. Keep `(source
token, entity kind, old key) → destination key` plus the snapshot fingerprint
in the reviewed plan. Allocate issue IDs independently of suffixes, reserve
existing destination keys, then translate structured edges, claim/run cycles,
event and delivery references. Keep prose, original payloads and hash-bound
receipts in the source namespace; never import process or replay authority.

| Fixtures to extend | Inputs and comparisons |
| --- | --- |
| CLI `monorepo`, `import_plan`, `run_worktree`, `user_config` | Linked and nested checkouts, two legacy catalogs in one checkout, same-name separate clones, non-Git and missing roots, symlink aliases and relocated copies. Compare owner-relative imports/includes, workspace and landing previews. |
| Core `store`, `content`, `blockers`, `epics`, `search_index` | Two sources with identical full IDs, suffixes, event numbers and epic names plus a populated destination. Compare legacy descriptions, saved fields, amended notes, cross-source edges, cycles, readiness and rebuilt search. |
| Core `runs`, `waits`, `recovery`; CLI `branch_gates`, `named_gates`, `worker` | Manual waits, historical receipts, unresolved publication, live leases, enabled automation and conflicting destinations. Compare history and evidence bytes; block activation on ownership or unresolved references. |
| CLI `upgrade`, core `store.rs` admission tests, `scripts/fixtures/schema_v25.sql` | Project fixtures 26–29 and retired, newer, invalid and WAL-bearing sources. Test refusal separately from offline translation, duplicate snapshots, drift, interrupted activation and rollback. |

## Standard bundle conformance

Conformance exercises the shipped bundle through the same catalog, compiler and
CLI as consumers; it is not parity with a historical `standard@1`. For bundle or
gate changes, run the relevant scoped contracts from the repository root:

```sh
cargo test --locked -p trk-core --test config_v2_builtin --test config_v2_catalog --test config_v2_resources --test content
cargo test --locked -p trk-agent --test standard_bundle --test standard_catalog --test plan_prompt --test standard_landing
cargo test --locked -p trk-core --test config_v2_gates --test config_v2_gate_discovery --test waits
cargo test --locked -p trk-cli --test named_gates --test branch_gates --test production_gate --test schema2_gates
cargo test --locked -p trk-cli --test cli filing::
```

The core contracts cover definitions, eligibility, explicit manual waits
and durable exact-result restoration. CLI gate tests cover arbitrary
project/imported handlers, pending/satisfied/attention results, protocol failures,
revoked or changed definitions, restart and stale-result handling, local/PR
completion evidence, and opt-in isolated production observation with receipt-only
recovery. In particular, `imported_bundle_controls_unknown_gate_provider_policy_and_display`
replaces a provider, policy and authored display schema without core changes;
`github_unknown_status_is_visible_until_authenticated_merge_completes` and
`github_conflict_and_failed_head_ci_reopen_without_merge_authority` exercise the
standard GitHub path. Keep these on the public discovery → wait → queue → read
path: changing a gate must not require a gate-name switch in the runner or renderer.
Read-only views must render stored evidence without executing handlers or querying
providers.

Gate CLI fixtures require Python 3 and Git and use isolated offline `gh`/transport
stubs, without authentication or network access. `standard_landing` runs the
current local and read-only PR handler scenarios; `branch_gates` exercises them
through CLI admission, queue execution and completion evidence. These checks do
not qualify real GitHub credentials, a live harness or an operator's production
sandbox. For presentation changes, also
run the real-CLI Herdr contract described above.

The release workflow runs the scoped bundle/catalog/prompt/answer contracts,
`standard_landing` handler scenarios and CLI `branch_gates` contracts before its
native build, then exercises the extracted archive through
`scripts/packaged_bundle.py` as described below. The remaining gate contracts
above supplement that packaged-consumer trial; neither replaces the other.

<a id="releasing-010"></a>

## Releasing trk

Only a maintainer decides to release. Merging a PR never publishes. Do not reuse
`v0.1.0`: it identifies the incompatible project tracker. Identify builds by
commit, not just Cargo version.

This repository's [PR landing policy](https://github.com/rodrigosetti/trk/blob/main/bundles/trk/version.md.j2)
asks for one version bump per trk-managed PR, including docs-only work: PATCH for
compatible fixes/docs/maintenance, MINOR for compatible features, MAJOR for breaks
to supported behavior. Take the highest impact once and recompute from the latest
intended GitHub `main`, not a previous branch bump. Keep SQLite, configuration,
JSON and other protocol versions independent of the application version.
This is prompt guidance, not a CI check or a guarantee of unique versions
across concurrent merges or externally authored PRs.

### Publish from main

1. After human PR merges, review the landed `main` SHA, Cargo version and
   [changes](https://github.com/rodrigosetti/trk/blob/main/CHANGELOG.md).
   Versions can be skipped. The workflow neither edits `main` nor bumps Cargo.
2. In **Actions → Release archives → Run workflow**, select **main**, choose
   **publish** instead of the default **validate**, and click **Run workflow**.
   Leave `tag` blank or enter the expected `vVERSION` as an extra check.
   One run qualifies, tags and publishes; no tag push or second dispatch.
3. Record the run URL, SHA and result. Check the public release's commit,
   notes, `CHANGELOG.md`, two archives, installer and `SHA256SUMS`. Versions
   starting with `0.` or containing `-` are prereleases.

The dispatch SHA is fixed at start. The workflow checks the generated web
assets, workspace tests, lint and Chrome trials on Linux, then the native
archive, installer and cutover trials below. The packaged `trk --version` must
match Cargo plus the abbreviated Git commit (at least ten characters). After
assembly the publisher regenerates the notes from that checkout, checks both
manifests and all sums, and confirms the SHA is still the tip before creating
the annotated tag. The tag pins that decision even if more PRs land during
upload. The same job uploads to a new draft and checks GitHub's asset digests
and tag identity before making that draft public.

Maintainers need Actions dispatch access (repository write). Only the final
publisher in `rodrigosetti/trk` requests `contents: write` for `GITHUB_TOKEN`;
other jobs use `contents: read`. Tag rules must allow the workflow to create
`v*` tags. Keep tag creation restricted to trusted publishers and protect tags
against updates and deletion. No PAT, PR write, branch protection exception or
follow-up workflow trigger is needed. If policy denies publication, stop and
consult the repository owner.

### Changelog history

Add each change as a top-level `- ` bullet under **Unreleased**, with indented
continuations. Leave previously published bullets intact; add corrections as
new bullets. The checkout is a cumulative input, not the rendered release log.
The workflow walks published release tags in Git history (including prereleases),
subtracts complete previously published bullets regardless of order, and puts
only new changes in this release's notes. It ships a generated `CHANGELOG.md`
with **Unreleased** cleared, versioned sections and earlier history preserved.
A tag alone is not a release boundary. Keep manually promoted version sections
intact: the workflow compares their bodies with the published tags. Missing
history or edited published entries stop the run. **Publish** requires new
**Unreleased** entries even if a matching version section exists; only the
manual tag flow publishes prewritten version notes. Correct the source by PR,
not by moving a tag.

### Interrupted or conflicting runs

Publishers share a concurrency group; GitHub may replace a pending run. Inspect
the original run, GitHub tags, drafts and public releases before retrying.

- Before tag creation, fix failing checks by PR or rerun a transient failure.
  If `main` advanced, review the new tip and dispatch there instead.
- After tag creation, verify the annotated tag's commit and `Release run:` ID.
  If upload stopped, remove **only** that run's verified incomplete draft,
  keeping the tag. Use **Re-run failed jobs** on the original run while its
  artifacts are available (seven days), or **Re-run all jobs** on that run to
  rebuild. Only that run can reuse its exact tag. Never retarget or force it.
- If the release is public, verify it instead of retrying, even if the last
  response was lost. A different tag owner, unexpected draft, changed history
  or unavailable original run requires maintainer review. Use a fresh version
  through a PR rather than replacing published assets.

### Manual annotated tag alternative

For the existing human tag flow, land a PR with **Unreleased** empty and the
matching version section populated. When rolling up cumulative entries, start
from the last published `CHANGELOG.md` asset and promote only new entries.
Verify the exact landed SHA with the validation run below, including both
native trials. From a clean, current checkout push only its annotated tag:

```sh
candidate='<full verified landed commit SHA>'
version=$(git show "$candidate:Cargo.toml" | python3 -c 'import sys,tomllib; print(tomllib.load(sys.stdin.buffer)["workspace"]["package"]["version"])') &&
  git merge-base --is-ancestor "$candidate" origin/main &&
  git tag -a "v$version" "$candidate" -m "trk $version" &&
  git push origin "refs/tags/v$version"
```

The tag push must point to a commit on `main` and match Cargo exactly. It runs
the same checks and draft publication without creating another tag. Recover by
rerunning that tag's original workflow, never by pushing a replacement.

Before installing the release, users should finish active sessions and follow the
[upgrade procedure](install-upgrade.md). Contributors retain `./install.sh`, which
builds and installs from their checkout with a locked dependency graph.

### Archive contract and supported systems

| Archive | Native runner / supported OS floor | libc floor |
| --- | --- | --- |
| `trk-VERSION-aarch64-apple-darwin.tar.gz` | macOS 15, arm64 | macOS system libc |
| `trk-VERSION-x86_64-unknown-linux-gnu.tar.gz` | Ubuntu 22.04, x86-64 | glibc 2.35 |

These are conservative supported floors, not claims that older systems cannot run
the binary. Other Linux distributions need glibc 2.35 or newer; musl is not supported.
macOS builds set `MACOSX_DEPLOYMENT_TARGET=15.0`. Each archive has one versioned
directory containing `trk`, `LICENSE`, `skill/`, `SKILLFILES`, `api/` (OpenAPI
and generated client), the offline `install-upgrade.md` and `RELEASE.json`
(version, full and abbreviated commit, target, OS/libc floors). Both builds use
`cargo build --release --locked --package trk-cli --bin trk --target <target>`.

Before building, the native release jobs reuse scoped Rust checks for the current
bundle: core builtin/catalog/resource resolution; agent standard bundle/catalog,
prompt and local/PR landing contracts; CLI filing, multi-checkout execution,
worker scoping, queue delivery, cleanup, upgrade and offline import recovery.
These assert current behavior, not backward parity with a previous `standard@1`.
Check affected prior configurations separately. A break to supported configuration
requires a major application version even when the bundle identifier is unchanged;
see [configuration upgrades](config-schema-2.md#upgrading-bundle-references-and-configuration).

The gate extracts the actual archive into a temporary directory and isolates
`HOME`, configuration and tracker/Git environment. `scripts/release.py` checks
the extracted binary's version against Cargo and the checkout commit, then
runs the independent [quick start](issues.md#quick-start) without Git or launchers,
and compares the embedded manuals and linked package skill byte-for-byte with
`skills/trk/`. With Git available it files independent issues in two checkouts,
selects a checkout for a change and checks that a filtered ready view respects
an independent blocker. Neither checkout needs tracker files.

It then invokes `scripts/packaged_bundle.py` with that same extracted binary:

- New local and GitHub installations select their expected branch landing without
  copied standard resources; literal answer text survives rendering.
- Absolute and declaring-manifest-relative path imports consume a complete
  vendored standard tree without changing its bytes.
- The fully custom example has no `use`, imports or implicit standard activation.
- Opt-in review uses reviewer/notes with no branch landing or approval authority.
- A hard incident type inherits bug fields/evidence, appends guidance, and selects
  explicit role/compute overrides; `--agent` retains type evidence and PR
  delivery.

These bundle previews use discovery-only tools, without GitHub or a live harness.
The separate `web/packaged-smoke.mjs` trial pairs real Chrome and uses browser
controls to admit a supervised fixture session. Its OMP driver loads the generated
plugin, negotiates an external stdio MCP tool and records a note via the packaged
CLI. No trk MCP endpoint is shipped. The session commits to a disposable worktree
and waits through server restart. The browser checks the note and starts the
queue. Require verified `main` at the delivered commit, one next admission,
and disabled intent after a second restart. Node drives tests but is absent
from the tracker PATH. This does not qualify a real model provider or launcher.

Both native jobs must also pass the historical trials below before archive
upload. A separate assembly job requires both target manifests
to match the planned full commit and version, then computes SHA-256 over the
compressed archives, installer and generated changelog. A failed target
prevents publication.

### Exercising releases without publishing

Branch pushes do not start **Release archives**, even when release scripts,
bundles or web assets change. After the workflow is on `main`, use
**Actions → Release archives → Run workflow** to validate a selected branch
or tag. Keep **validate** selected. `tag` optionally asserts the expected Cargo
tag. Even a dispatch on an existing tag cannot publish. For exact-candidate
evidence, push the committed
issue branch and dispatch with `gh workflow run release.yml --ref trk/04kq7`,
substituting your actual branch name.
Record the run URL and verify its `headSha` equals the full candidate commit;
GitHub dispatch requires a branch or tag ref, not a raw SHA. Keep the branch fixed
until the run completes. Require both native **Packaged trial** jobs and
**assemble** to succeed and **publish** to be skipped.

Download `release-assets` from the completed run. On Linux use
`sha256sum --check SHA256SUMS`; on macOS use `shasum -a 256 --check SHA256SUMS`.
The artifact includes both archives, checksums, and the proposed release notes.
Local checks require full Git history, Python 3.12+, Rust, Node 24+ and Chrome:

```sh
npm --prefix web ci --ignore-scripts
npm --prefix web run check
python3 -m unittest discover -s scripts -p 'test_release.py' -v
python3 scripts/release.py plan
python3 scripts/release.py build --target aarch64-apple-darwin  # on arm64 macOS
# Linux x86-64: use --target x86_64-unknown-linux-gnu instead.
python3 scripts/build_predecessors.py
python3 scripts/qualify_cutover.py dist/*.tar.gz  # one native archive in dist/
```

`plan --tag v9.9.9` must fail before any build. `assemble` requires both archives;
do not bypass it or use a local cross-build as evidence of a native packaged trial.
Generated files live in ignored `dist/`. Build outputs remain in this worktree.

### Upgrade, recovery, and uninstall trial

`build_predecessors.py` uses a private clone and locked native builds of
`v0.1.0`, the last pre-server per-user build and first dashboard default.
`qualify_cutover.py` checks the exact predecessors and extracted candidate.
Both SQLite 30 trials preserve a drained run and uncommitted work, interrupt
backup creation, migrate to 31, reject an old writer, recover a stale socket,
check disabled intent and restore the original home and guidance. The dashboard
trial also checks refusal while the old foreground owner still runs.

To run the project portion alone:

```sh
python3 scripts/exercise_upgrade.py \
  --previous /path/to/retained-previous/trk \
  --current /path/to/unpacked-current/trk
```

The trial requires Python 3.12+, Git, and tar. It backs up a disposable project
created with the previous binary, then checks that the current binary refuses
the obsolete selector and cannot adopt the project as an installation. A fresh
user home starts empty, creates an independent issue with a bare ID, and retains
it on repeat setup without changing the old project. The trial checks rollback and uninstall
with the matching old binary, then real offline import, lookup, clean rollback
and refusal to lose a post-activation write followed by `keep`.

Use a previous prefix-capable project binary with schema-2 configuration. The
two binaries never share a database. Use retained native binaries from the
supported baseline and the candidate's
actual unpacked archive. Keep build outputs and disposable fixtures inside the
issue worktree, with `TMPDIR` under its `target/` directory.

Launcher compatibility needs separate checks; the database-only trial above is
not evidence of a live launcher's wake, restore or cleanup behavior. For launcher
changes, exercise supported previous-release and skipped-release starting
points with mixed named Rex, tmux, hc, Herdr and custom profiles:

- Preserve configuration/order, unrelated resources, history and original-profile
  provenance across upgrade and restart; changing defaults affects new runs only.
- Cover active, waiting, ended and replaced attempts. Delayed wake/resume delivery
  must not grant stale authority or mutate a replacement claim.
- Check missing profiles, unsupported operations, unknown liveness and unavailable
  Rex endpoints without redirecting delivery, reaping unknown sessions or deleting
  uncertain resources. Keep history/inbox inspection available offline.
- Keep terminal delivery distinct from harness acknowledgement/completion and
  conversation restore; native Rex adds no historical pi-host inbox/restore parity.

Use isolated launcher fixtures for deterministic compatibility coverage and scoped
real-launcher qualification for the behavior being claimed. A passing fixture is
not proof of a live harness's unattended readiness; no launcher retirement or
forced migration is part of these checks.

### Adding a SQLite migration

Configuration grammar **2** is a separate contract from SQLite. The installation
floor is **30** and the current version is **32**, with SQLite application ID `TRKU`.
New installations execute the current schema directly. Project versions 26–29
are historical inputs, not an in-place migration path. Exercise offline import,
historical migrations and backup tests on disposable databases only.

For each future database change:

1. Assign a new, monotonically increasing SQLite version. Released version
   identities and migration steps are immutable: never renumber, repurpose or
   edit an existing step to mean a different schema.
2. Append the new SQL step to the ordered migration sequence and update the
   current schema used by fresh installations. Apply pending steps in order
   inside the migration transaction; advance the version only with successful
   schema/data changes. Do not reintroduce historical replay for new databases.
3. Preserve preflight ordering: reject unsupported old/new versions, unsupported
   retained state and live ownership/queue activity before database modification
   or migration-backup changes. The 26 → 27 step rejects populated
   `waiting_check`/`last_check_exit`, any `legacy_wait_result` row and accepted-wait
   JSON containing `legacy_shell` or `legacy_record` definitions before removing
   the obsolete columns and table. Active latest named-gate waits are refused
   because their policy fingerprint semantics changed; historical completed gate
   evidence is retained unchanged. Never erase evidence to make a migration pass.
   SQLite read-only opens can still change WAL/SHM. Keep source-preserving
   admission at initial CLI entry, before source SQLite connections; runtime
   readers must use SQLite-coordinated handles rather than raw file snapshots.
4. Retain consistent pre-migration snapshots, transactional rollback, pending
   failure snapshots and successful-backup retention. Snapshot creation failure
   must prevent migration. Recovery remains operator-controlled; never reset,
   downgrade or restore automatically.
5. Add isolated fixtures for every supported starting version and compare their
   migrated schema with a fresh database, including indexes and constraints.
   Assert user data preservation and current-version reopen behavior. Exercise
   failure after a partial step, rollback and version preservation, backup
   failure/retention, unsupported-version and legacy-state no-write rejection,
   plus live ownership and queue guards. Include unsupported states regardless
   of issue status; a closed issue is not permission to discard legacy evidence.

Run scoped migration tests and their affected callers on disposable databases.
Never point fixtures at a live tracker home or old project database, change `user_version` to
pretend a current schema is historical, or qualify recovery using only a fake
version number. Keep genuine baseline fixtures and the native-binary operator
trial above: neither substitutes for the other.

### Why a small Actions workflow

[cargo-dist](https://axodotdev.github.io/cargo-dist/book/introduction.html) generates
a release pipeline, archives, manifests, and optional installers. It is useful
when distributing to more platforms and package managers. For two native tarballs
and no generated installers, it adds a tool/version and generated configuration
while still needing our custom scratch-repo gate. The small pinned Actions matrix
and Python standard-library helper keep this gate explicit, with one publication
job and no new build dependency. Reconsider cargo-dist if distribution expands;
do not maintain parallel release pipelines.

## Layout

| Crate | Role |
| --- | --- |
| `trk-core` | The state machine, claims and leases, the waiting queue, query language, `Store` (the only writer) |
| `trk-app` | Shared dashboard, issue detail and activity reads for the CLI and local server |
| `trk-agent` | Agent definitions, prompt rendering, harness profiles and launch specs |
| `trk-cli` | The `trk` binary, rendering, `trk queue run`, `trk run` and the launcher templates |

`seed/` holds installation settings; `bundles/standard/` holds the standard
catalog, prompts and gates. `skills/trk/` supplies shared agent guidance.
`web/` holds the embedded browser console and its Playwright trials.

## Notes on the implementation

- **CLI layout**: `crates/trk-cli/src/main.rs` owns arguments and process orchestration; `src/commands/` holds command implementations. Integration fixtures live in `tests/cli.rs`, with topic modules under `tests/cli/`.
- **Read models**: `trk-core::view` exposes typed issue, claim, derived-state and run views. Serialize at presentation boundaries (`Ctx::show` retains its JSON interface); run decisions use typed fields. `trk-cli/src/check/view.rs` defines the serde condition-result variants shared by rendering and restart handoff.

- **Harness names**: the Claude Code profile is `claude-code`, matching `agent:claude-code:<id>`.
  A harness is registered the first time one of its sessions acts.
- **Tracker interface**: all agents use the shared CLI skill. Instructions and
  briefings are launch inputs, not MCP server instructions. Additional configured
  MCP servers are independent of trk and must survive profile migrations.
- **Harness policies**: tracker lifecycle commands require shell execution. A
  read-only/no-tools policy that removes the shell cannot operate trk; harness
  tool restrictions are not an issue permission boundary or a filesystem sandbox.
- **Session liveness** comes from the local claim's terminal via its pinned
  launcher's `exists` operation or Herdr driver, not a tracker server process.
- **`trk queue run` lock**: a row holding the runner's PID, host, start time and active
  condition process group. Automatic recovery requires the same-host runner and its
  condition group to be confirmed gone. A dead runner PID alone is insufficient:
  a live condition group, ambiguous process identity, or unknown/remote host retains the lock.
- **`TRK_NOW`** fixes the clock, for tests.

## Building the manual

The [manual](https://rodrigosetti.github.io/trk/) is built with
[mdBook](https://rust-lang.github.io/mdBook/). Install the version pinned in
`.github/workflows/pages.yml`, then build or preview from the repository root:

```sh
cargo install mdbook --version 0.5.4 --locked
mdbook build
mdbook serve --open
```

`book.toml` uses `docs/` as its source and `docs/SUMMARY.md` as its navigation.
Add new chapters to the summary; generated HTML goes in the ignored `book/`
directory. Use relative links between chapters and absolute GitHub URLs for
repository files outside `docs/`, so links work both in source and on Pages.

The **Manual** workflow builds pull requests, pushes to `main`, and manual runs.
Only builds on `main` deploy, using the `github-pages` environment. A repository
administrator must enable **Settings → Pages → Build and deployment → Source:
GitHub Actions** before the first deployment. No deployment branch or token
secret is required; the deploy job uses the workflow's Pages and OIDC permissions.
