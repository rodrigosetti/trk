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

GitHub Actions runs the workspace tests, lint, and Herdr mod tests on
`ubuntu-latest` and `macos-latest` for pushes and pull requests. The Rust matrix
covers both the minimum supported Rust version (MSRV), read from
`workspace.package.rust-version` in `Cargo.toml`, and current stable. Herdr mod
tests use Node.js 24 and
`node --experimental-vm-modules --test herdr/mods/*/*.test.mjs`.

The mod suite requires Cargo: its contract regression builds the current CLI in
the worktree's `target/`, installs an isolated temporary project, and renders real
dashboard/detail envelopes and a note submitted through the dashboard. Keep this
consumer test in step with JSON schema changes; fabricated envelopes alone cannot
detect a stale embedded mod version.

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

## Per-user tracker transition

`PER_USER_TRACKER_SPEC.md` in the source root is the approved design. Until
cutover, use the installed CLI for coordination and `cargo_bin("trk")` for
fixtures. Give each fixture its own temporary home, user settings, database
and Git roots. Clear inherited tracker, actor/run and launcher selection **in
the child only**, then set fixture values. Bound Git discovery with
`GIT_CEILING_DIRECTORIES` when temporary directories are inside a worktree;
use an explicit tracker for an uninstalled non-Git fixture. Never let a
candidate discover the surrounding live tracker.

### Legacy assumptions to migrate

| Boundary | Current owners and dependencies |
| --- | --- |
| Discovery and storage | CLI `env::Location` handles `--dir`/`TRK_DIR`, nearest database, linked checkout mirroring and the explicit directory's parent. `commands/{install,upgrade,project,show,observe}` use installation paths, provenance, backups and qualified reads. `show_snapshot` locks database/WAL files. `upgrade/application` locks the directory across config replacement. |
| Catalog and prompts | `schema2`, core `config_v2/{graph,resources,catalog,effective_settings}` and agent `plan_prompt` retain user/project graphs and declaring bundle identities. Standard roles and workflows guard optional checkout facts and use a separate manifest target. Only branch landings require a worktree. |
| Launch identity | CLI `commands/{claims,agents,install/guided,upgrade/semantic}` and `run/schema2` distinguish invocation Git, selected primary, component cwd and session files. `launcher`, `rex`, `herdr`, `session`, `run_status` and core `run`, `rex`, `worker`, `wake` retain profile, destination, run, claim and generation bindings. `gates` inspects actual worktree metadata; `check/gate` and the branch handlers use pinned context, not current cwd. |
| Locks and cleanup | `check/{lifecycle,supervisor,watch}`, `worker` and `check.rs` use queue-control, queue-supervisor, worker-dispatch and worker-retirement files, queue logs, SQLite check ownership and GC reservations. Supervisor children and dashboard commands propagate `TRK_DIR`. `gc` and `herdr/cleanup` check configured roots and recorded resources. Git `info/exclude.trk.lock` and `skill`'s install lock protect their own targets, not the database. |
| IDs and clients | Core `config`, `config_v2`, `store::{check_prefix,Ctx::resolve}` and `ops` validate, allocate and resolve prefixed IDs and suffixes. Check schema SQL, seed settings, install/guided defaults, `whoami`, qualified `show`, exact `observe`, dashboard `highlight_ids`, terminal naming, branch names and gate bindings together. Herdr `trk` pins `--dir`; `trk-tabs` watches project database paths. Include `skills/trk`, packaging, dashboard tour and upgrade scripts in selector changes. |

### Offline import fixture matrix

Build disposable sources, not copies of a running installation. Keep `(source
token, entity kind, old key) → destination key` plus the snapshot fingerprint
in the reviewed plan. Allocate issue IDs independently of suffixes, reserve
existing destination keys, then translate structured edges, claim/run cycles,
event and delivery references. Keep prose, original payloads and hash-bound
receipts in the source namespace; never import process or replay authority.

| Fixtures to extend | Inputs and comparisons |
| --- | --- |
| CLI `monorepo`, `qualified_show`, `run_worktree`, `user_config` | Linked and nested projects, two catalogs in one checkout, same-name separate clones, non-Git and missing roots, symlink aliases and relocated copies. Compare owner-relative imports/includes, workspace and landing previews. |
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

## Releasing 0.1.0

The first public release is **0.1.0 (beta)**. A human performs the release after
the release changes have landed on `main`; agents must not create or push the tag.

1. In the release checkout, ensure `main` is up to date and the working tree is clean.
   Confirm `workspace.package.version` in `Cargo.toml` is `0.1.0`.
2. Review [CHANGELOG.md](https://github.com/rodrigosetti/trk/blob/main/CHANGELOG.md), replace the pending release date with the
   actual release date, and commit and land that change before tagging.
3. Record the full candidate commit SHA. Run `cargo test --workspace --locked`,
   `cargo lint`, and
   `node --experimental-vm-modules --test herdr/mods/trk/main.test.mjs` on that exact
   commit. Resolve failures before proceeding. Rehearse **Release archives** on a
   remote branch with `workflow_dispatch` (never publishing), and record its URL,
   head SHA and outcome, or the access blocker.
4. Finish any active trk sessions before running `./install.sh`, then `trk --version`.
   A Git checkout build prints
   `trk 0.1.0 (<commit>)`, where `<commit>` is the build's abbreviated Git commit
   (requested at 10 characters, longer if needed for uniqueness). Check that it
   matches the release commit. Without Git metadata, it prints `trk 0.1.0`.
   The version comes from Cargo plus the build commit, not the tag name.
   For candidate verification while sessions remain active, do not replace the live
   binary: install with `cargo install --path crates/trk-cli --locked --root "$sandbox/install"`
   into a temporary directory under this worktree's `target/`. Use an isolated
   `HOME`, configuration directories and `PATH` for the installed binary's smoke
   check, without inherited tracker/session variables. Keep the build cache in this
   worktree; do not invoke the live binary or refresh its Herdr mod.
5. **Human only:** after landing, confirm the landing receipt identifies the exact
   candidate SHA verified above, and that it is an ancestor of `main`. Pending
   landing is not release readiness. If integration creates a different commit,
   repeat the candidate checks, isolated install smoke and archive rehearsal on
   that new SHA; neither an unverified merge nor a moving `main` tip is a candidate.
   Create an annotated tag on the explicit verified landed SHA and push only it:

   ```sh
   candidate='<full verified landed commit SHA>'
   git merge-base --is-ancestor "$candidate" main &&
     git tag -a v0.1.0 "$candidate" -m "trk 0.1.0" &&
     git push origin refs/tags/v0.1.0:refs/tags/v0.1.0
   ```

6. Watch **Release archives** for that tag. It rejects a tag that does not exactly
   equal `v` plus `workspace.package.version` before building. Both native runners
   must pass the packaged trial below before the workflow creates a draft release,
   uploads both archives and `SHA256SUMS`, then makes the release public.
   `0.x` and version-suffixed releases are marked prereleases. Notes come from the
   matching version section of `CHANGELOG.md`, with the full build commit and
   supported platform floors appended. If upload fails, remove the incomplete draft
   before retrying; the workflow does not overwrite an existing release.

Before installing the release, users should finish active sessions and follow the
[upgrade procedure](install-upgrade.md). Contributors retain `./install.sh`, which
builds and installs from their checkout with a locked dependency graph.

### Archive contract and supported systems

| Archive | Native runner / supported OS floor | libc floor |
| --- | --- | --- |
| `trk-0.1.0-aarch64-apple-darwin.tar.gz` | macOS 15, arm64 | macOS system libc |
| `trk-0.1.0-x86_64-unknown-linux-gnu.tar.gz` | Ubuntu 22.04, x86-64 | glibc 2.35 |

These are conservative supported floors, not claims that older systems cannot run
the binary. Other Linux distributions need glibc 2.35 or newer; musl is not supported.
macOS builds set `MACOSX_DEPLOYMENT_TARGET=15.0`. Each archive has one versioned
directory containing `trk`, `LICENSE`, and `RELEASE.json` (version, full and abbreviated
commit, target, OS/libc floors). Both builds use
`cargo build --release --locked --package trk-cli --bin trk --target <target>`.

Before building, the native release jobs reuse scoped Rust checks for the current
bundle: core builtin/catalog/resource resolution; agent standard bundle/catalog,
prompt and local/PR landing contracts; and CLI named-answer filing. These assert
the shipped package's behavior, not backward parity with a previous `standard@1`.
Bundle API changes may ship without a new major; see
[the release policy](config-schema-2.md#upgrading-bundle-references-and-configuration).

The gate extracts the actual archive into a temporary directory and isolates
`HOME`, configuration and tracker/Git environment. `scripts/release.py` checks
the extracted binary's version against Cargo and the checkout commit, then
installs a scratch project, materializes the embedded skill, creates an issue
with required named answers and reads it back through `list`.

It then invokes `scripts/packaged_bundle.py` with that same extracted binary:

- New local and GitHub installations select their expected branch landing without
  copied standard resources; literal answer text survives rendering.
- Absolute and declaring-manifest-relative path imports consume a complete
  vendored standard tree without changing its bytes.
- The fully custom example has no `use`, imports or implicit standard activation.
- Opt-in review uses reviewer/notes with no branch landing or approval authority.
- A hard incident type inherits bug fields/evidence, appends guidance, and selects
  explicit project role/compute overrides; `--agent` retains type evidence and PR
  delivery.
- Supported schema-2 configuration review/apply preserves historical descriptions
  and custom resources, then produces an inspectable current plan.

These consumer scenarios run offline with discovery-only command stubs: no real
harness or GitHub request executes. Plans are dry-run; branch merging and PR
conditions are covered by the scoped Rust checks, not live services. Rust and
Node.js are not invoked by the extracted CLI; Git is required. Only a successful
trial uploads its archive. A separate assembly job requires both target manifests
to match the planned full commit and version, then computes SHA-256 over the
compressed archive bytes. Only tag-push events can enter the write-permission
publish job. A failed target prevents publication.

### Exercising releases without publishing

Push an issue branch that changes the release workflow, its Python helpers or
the standard bundle: **Release archives** runs both native packaged trials and
uploads the same `release-assets` Actions artifact, but skips publishing. No tag is needed.
After the workflow is on `main`, **Actions → Release archives → Run workflow**
also supports a dry run on a selected branch. Leave `tag` empty to use Cargo's
version, or supply a candidate tag to validate it. Even a manual run on an
existing tag cannot publish. For exact-candidate evidence, push the committed
issue branch and dispatch with `gh workflow run release.yml --ref <issue-branch>`.
Record the run URL and verify its `headSha` equals the full candidate commit;
GitHub dispatch requires a branch or tag ref, not a raw SHA. Keep the branch fixed
until the run completes. Require both native **Packaged trial** jobs and
**assemble** to succeed and **publish** to be skipped.

Download `release-assets` from the completed run. On Linux use
`sha256sum --check SHA256SUMS`; on macOS use `shasum -a 256 --check SHA256SUMS`.
The artifact includes both archives, checksums, and the proposed release notes.
Local checks (Python 3.12+, then Rust for the native build) use the same helpers:

```sh
python3 -m unittest discover -s scripts -p 'test_release.py' -v
python3 scripts/release.py plan --tag v0.1.0
python3 scripts/release.py build --target aarch64-apple-darwin  # on arm64 macOS
# Linux x86-64: use --target x86_64-unknown-linux-gnu instead.
```

`plan --tag v9.9.9` must fail before any build. `assemble` requires both archives;
do not bypass it or use a local cross-build as evidence of a native packaged trial.
Generated files live in ignored `dist/`. Build outputs remain in this worktree.

### Upgrade, recovery, and uninstall trial

The following trial is for **historical project binaries only**. It expects
migration on open and must not be used to qualify the per-user installation.
For that boundary use the `trk-core` storage and `trk-cli` admission tests.

```sh
python3 scripts/exercise_upgrade.py \
  --previous /path/to/retained-previous/trk \
  --current /path/to/unpacked-current/trk
```

The trial requires Python 3.12+, Git, and tar. It isolates HOME, user configuration
and tracker environment in a disposable repository. The previous binary installs
a project, creates an issue, and customizes the queue interval and a project prompt.
After stopping its queue, the trial backs up the entire `.trk/` and retains its binary.
It checks migrate-on-open and the automatic database snapshot, ordinary installation,
fresh-process restart, issue/config/prompt preservation, `newer_database` from the old
binary, and full-directory recovery with the matching old binary. It creates a
post-upgrade issue/config change to prove recovery actually returns to the backup.
Finally it removes the archive-installed executable, checks every project data file
and the generated skill remain unchanged, and reinstalls to reopen the issue.
It does not start agent harnesses or exercise live session migration or Herdr UI.

The previous binary must create SQLite schema **26** and supported schema-2
configuration; the second must support a project upgrade through 27–29. Retain both binaries'
exact build identities. An older pre-baseline revision is not an upgrade fixture:
it must be rejected without modification, not silently imported. The trial fails
rather than skipping migration coverage when both database schemas match.
Use retained native binaries from the supported baseline and the candidate's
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
floor and current version are **30**, with SQLite application ID `TRKU`.
New installations execute the current schema directly. Project versions 26–29
are frozen test inputs, not a migration path into the installation. The
historical project migration and backup tests use disposable databases only.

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
Never point fixtures at the repository's real `.trk/`, change `user_version` to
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
| `trk-agent` | Agent definitions, prompt rendering, harness profiles and launch specs |
| `trk-cli` | The `trk` binary, rendering, `trk queue run`, `trk run` and the launcher templates |

`seed/` holds the default configuration, embedded into the binary for `trk install`.
`herdr/` holds the Herdr mod and layout, embedded the same way.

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
