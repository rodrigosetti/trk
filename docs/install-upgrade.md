## Install and upgrade

### Beta compatibility

trk is beta. The JSON envelope, identified by `schema_version`, and its error codes
are intended to be stable, as is the CLI command interface. Treat `schema_version` as
the JSON API version, not the application version or the SQLite schema version.
Config keys, bundled public exports, required filing fields, prompt inputs,
authority/workflow contracts, seed prompts, the database schema across trk versions,
and the Herdr mod may change without notice. Bundle changes do not require a new
`@` major and need not retain old exports or prompt behavior. Keep backups of
`.trk/` before upgrading; do not assume an older binary can open a database
migrated by a newer one.

See the [changelog](https://github.com/rodrigosetti/trk/blob/main/CHANGELOG.md) for release changes and the
[release steps](development.md#releasing-010) for version and tag details.

### Installation

The binary, project data, shared user configuration, and optional Herdr integration
are separate. There is no self-updater. Use the same binary channel for upgrades
and removals, and check `command -v trk` and `trk --version` afterward so another
copy on `PATH` does not hide the replacement.

#### Release archives

Download from [GitHub Releases](https://github.com/rodrigosetti/trk/releases).
Published archives support arm64 macOS 15+ and x86-64 Linux with glibc 2.35+
(Ubuntu 22.04+); other systems need a source build. Projects can live outside Git;
Rust, Herdr, and an agent harness are not needed just to track issues.

In an empty download directory, select the release and target explicitly:

```sh
set -eu
version=0.1.0
target=aarch64-apple-darwin
# Linux x86-64: target=x86_64-unknown-linux-gnu
archive="trk-$version-$target.tar.gz"
url="https://github.com/rodrigosetti/trk/releases/download/v$version"
curl --fail --location --remote-name "$url/$archive"
curl --fail --location --remote-name "$url/SHA256SUMS"
grep "  ${archive}$" SHA256SUMS > selected.sha256
shasum -a 256 --check selected.sha256
# Linux alternative: sha256sum --check selected.sha256
tar -xzf "$archive"
mkdir -p "$HOME/.local/bin"
install -m 755 "trk-$version-$target/trk" "$HOME/.local/bin/trk.next"
mv -f "$HOME/.local/bin/trk.next" "$HOME/.local/bin/trk"
"$HOME/.local/bin/trk" --version
```

Stop on a checksum error; do not extract or install that archive. Checksums detect
corruption, not an independently authenticated publisher. Keep `RELEASE.json`
with the downloaded archive for the build commit and platform floors.
Put `~/.local/bin` on `PATH`. An upgrade repeats this replacement **after the
backup procedure below**; it does not run project setup or refresh Herdr.

#### Source / Cargo installation

From a checkout of the desired revision:

```sh
./install.sh
```

This builds a release binary with locked dependencies and installs the `trk-cli`
package's `trk` binary to `$CARGO_HOME/bin/trk` when `CARGO_HOME` is set, otherwise
`~/.cargo/bin/trk`. Put that directory on `PATH`. It also refreshes Herdr mods
**if already installed**. To replace only the binary, without that refresh, use:

```sh
cargo install --path crates/trk-cli --locked --force
```

Select the intended tag or commit before rebuilding; see the
[release steps](development.md#releasing-010). Use the original Cargo installation
root if you customized it. Do not install an archive over a Cargo-managed binary:
remove the old channel's binary first if changing channels.

#### Optional Herdr refresh

After replacing the binary, `trk herdr install --if-installed` refreshes existing
machine-wide mods without reseeding projects. `./install.sh` and `trk install`
already perform this refresh. Development mod-folder symlinks are left untouched;
update their source separately. Personal layouts are preserved. See
[Herdr](herdr.md) if the dashboard reports an incompatible JSON schema.

trk keeps no global database; an optional user configuration can be shared across projects.
Set up each project:

```sh
cd ~/src/orch && trk install
```

`trk install` creates `.trk/` in the project root (by default, the primary git checkout
root): the database, the default config with every setting written out, and a `.gitignore`
that keeps all of it out of git. To install a project in a monorepo subdirectory, run
`trk --dir .trk install` from that subdirectory. It also installs the agent skill (see below).
Commands find the project from its subdirectories and corresponding paths in git worktrees.
Other project commands fail with `not_installed` until it has been installed.

Tracking only requires no launcher or authenticated harness. When you choose to
add agent execution, follow [Your first managed run](first-managed-run.md) for
the qualified local Rex/native harness path, human onboarding and an inspected,
verified local landing. This is optional; installation alone starts no agent.

Choose explicit bundle activation for a new project:

```sh
trk install --list-bundles              # local and github; no writes
trk install --bundle local              # implicit default: verified local merge
trk install --bundle github             # GitHub PR delivery
trk install --from /path/to/bundle.toml  # custom.compositions.local
trk install --from /path/to/team-seed    # legacy recursive directory copying
trk install --minimal                   # identity/base; shared-user inheritance
```

`--preset` and `--list-presets` remain compatibility aliases. Source options are
mutually exclusive; listing cannot be combined with install modifiers.
New normal installs write full ordinary project and machine settings together
with `schema = 2`, `use = "std.compositions.local"` (or `.github`), and
`[imports] std = "builtin:standard@1"`. No standard agents, types, prompts or
harness adapters are copied into the project. The grammar version `schema = 2`
is independent of the standard bundle's public API version `@1`.
Imports expose names; only `use` activates a composition.
Detection persists available `[launcher] use` and profiles, and selects
`[compute] default` for the first detected harness (`std.compute.normal`,
`normal_claude`, `normal_codex`, or `normal_pi`; OpenCode uses a local profile
without reasoning). With no detected harness, the composition default remains
and installation warns to edit `[compute] default`. Legacy configs retain
`[harness] prefer`; minimal inherits shared settings.

For a fresh built-in install with a detected native default harness and no shared
launcher choice, setup can discover an already-running local Rex without
starting it. After re-attesting its explicit Unix endpoint and checking API 31+
and required creation/lifecycle capabilities, it places profile `rex` first and
retains supported legacy profiles. This is a preference, not a Rex requirement:
Herdr, hc, tmux and custom profiles remain supported for new managed runs with
their own capability limits. Neither standard composition requires Rex. Shared
`launcher.use` and profiles are inherited rather than shadowed by generated seeds.
Existing project configuration and launcher order stay unchanged.

Before enabling managed runs or workers, inspect the selected launcher profile,
the explicit local endpoint for Rex, and the headless process environment.
Capability detection is not harness authentication or permission approval.
Changing selection affects new runs, not historical sessions. See
[launcher profiles](launchers.md).

A new schema-2 project cannot be combined with a nonempty unversioned user
`config.toml`. Setup reports that conflict before writing project files. Use
`--minimal` to keep inheriting legacy shared configuration, or explicitly migrate
the shared configuration before choosing a bundle; setup never converts it.

Both compositions activate eleven types: `change` (default), `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven route to `implementer` with the repository-change
workflow. Research and plan use researcher and planner with notes delivery;
ops uses operator with service-operation delivery; trk_config uses its dedicated
project-configuration workflow. Only repository changes receive local/PR landing.
`review` and `reviewer` are public building blocks, not automatically activated.
See [the standard catalog](config-schema-2.md#packaged-standard-compositions).

`local` needs no review or approval: `[run] verify` is its verification
command, and an empty value skips verification, not the merge. Set it explicitly for
your project. `github` requires GitHub CLI (`gh`) installed and authenticated;
installation warns when `gh` is missing. Authenticate with `gh auth login` before use.

`--from FILE.toml` imports the file's canonical absolute path under `custom` and
selects `custom.compositions.local`; the manifest must export that composition.
Dependencies, including standard if desired, must be explicit. Nothing implicitly
activates standard in a custom-only or minimal installation.

Built-in `builtin:standard@1` follows the installed binary; `@1` is a bundle API
identifier, not an immutable content pin or a backward-compatibility promise.
Breaking changes may ship within `@1`; use the
[current exports, fields and prompt contract](config-schema-2.md#current-public-exports-and-required-filing-fields)
when reviewing an upgrade. To vendor the exact bundle, obtain the reviewed source
revision matching the binary's build commit (recorded in the release's `RELEASE.json`).
Copy the complete bundle and all of its referenced resources, preserving relative
paths, into a location you control. Record the source commit, provenance and content
hashes of the manifest and resources, then import the copied manifest by path with
`--from /path/to/vendor/bundle.toml`. Review its dependencies too: a dependency on
`builtin:standard@1` still follows the binary. A path import is mutable, not an
immutable pin; preserve and verify the recorded contents before approving upgrades.

In a source checkout, the packaged entry point is
`bundles/standard/bundle.toml`; copy its complete directory rather
than only that manifest. Keep the reviewed source revision and checksums alongside
the vendored directory. In an existing schema-2 configuration, replace the
`std = "builtin:standard@1"` import with the vendored manifest's path, keeping the
same exported composition selection. Relative imports remain anchored at each
declaring manifest, not the invocation directory.

For compatibility, `--from DIR` still copies a fully resolved layout recursively
into `.trk/`, including nested and binary files, without built-in fallback.
Only regular files and directories are accepted; symlinks and special entries
are rejected. Supply your own `.gitignore` if wanted. A `presets/` directory is
ordinary content. To adopt bundles, migrate directory seeds to an explicit TOML
bundle manifest and pass that file, not its directory.
`--minimal` writes identity, prefix and base settings without project agents,
types or prompts; populate the shared user layer first. It does not delete
existing project resources or implicitly activate standard.

Legacy copied `config.toml` templates still support install-time email, prefix,
default-type, base and landing markers; other copied files remain unchanged.
These markers are not schema-2 import or template syntax.

After successful setup, `.trk/install-source.json` records provenance separately
from user-owned configuration. New built-in provenance has `kind = "bundle"`,
`name = "builtin:standard@1"` and `composition = "local"` or `"github"`.
Old preset provenance remains readable. Custom paths and shared minimal mode
are also recorded. `trk whoami` and install results expose `install_source` with
`available`, `unknown`, or `unavailable` status; missing sources never fall back
to local. Ordinary reinstalls preserve the record. Projects without metadata
remain unknown; only successful explicit `--force` reseeding replaces provenance.
Custom directory sources must not contain reserved `install-source.json`.

### Guided project setup

For interactive setup, opt in explicitly:

```sh
trk install --guided
```

Both stdin and stdout must be terminals. Guided setup rejects `--json`,
`--format json` / `jsonl`, and those values of `TRK_FORMAT`; it cannot be combined
with `--force`, `--bundle` (or `--preset`), `--from`, `--minimal`, or either listing alias.
`--prefix` is supported for a new configuration. Ordinary `trk install`, including
scripted and JSON installs, is unchanged and never asks setup questions, even in a terminal.

Choose tracking only (the default) or running agents. Tracking only skips agent
questions but activates the dormant standard catalog so you can create issues now
and revisit agent setup later. For a new agent setup, trk detects installed harnesses
and available launchers; choose a detected harness and a launcher, or foreground
execution without a launcher. If no supported harness is installed, setup stops
without writing files. Choose local landing or GitHub PR landing, then enter an
optional verification command. It is saved, not executed during setup. An empty
verification command skips verification, **not the local merge**.

The binary installed by `./install.sh` is separate from optional shared user
defaults and each project's `.trk/` database and configuration. Guided agent
setup offers shared resources only when they are usable, including valid agent
routing and an installed harness; otherwise it uses explicit standard activation.
Shared defaults are never rewritten by guided setup.

Before applying anything, trk previews the target files, agent skill, and any
unchanged shared resources. The final `Apply setup? [y/N]` defaults to no and
requires `y` or `yes`. Enter `q` at any question to cancel; EOF also cancels.
Cancellation writes nothing. On reruns, existing configuration bytes and custom
resources are preserved rather than rewritten; after choosing the mode, setup
skips the new-configuration questions and goes to preview and confirmation.
Reruns also avoid adding project resources that would shadow inherited shared files.
Successful setup ends with one `Next:` command to create an issue
(`trk create ...`).

Choosing an agent and launcher is setup, not proof of an unattended lifecycle.
Complete the [first managed run](first-managed-run.md) before enabling workers
or automatic landing. Foreground is an attended alternative; `--print` only
prepares a claimed run and does not start it.
Guided agent setup offers launcher choices explicitly; tracking-only setup does
not probe launchers.

### Upgrading existing projects

Inspect a project **before opening it with ordinary commands**:

```sh
trk upgrade                         # read-only preview
trk upgrade --json                  # the same report in the JSON envelope
trk upgrade --bundle local          # explicit source for legacy/unknown projects
trk upgrade --from /path/to/bundle.toml
trk upgrade --minimal
trk upgrade --bundle github --candidate /path/to/proposed.toml --json > review.json
```

Without an override, preview uses `.trk/install-source.json`. Unknown or unavailable
sources produce an incomplete-resource report and require explicit selection; they
never fall back to standard. Overrides affect this preview only, not provenance.
`--preset` aliases `--bundle`; source options are mutually exclusive.

The report separates pending SQLite migrations and automatic-backup implications
from missing seed files, differing files (local edits **or** newer defaults),
local-only resources, and recognized shipped prompts that install would upgrade.
It distinguishes missing files from those ordinary install would actually add:
existing projects never acquire missing built-in resource overrides, while custom
directory seeds can add missing files. Minimal mode does not seed standard resources.
Existing configuration, identity, data and custom resources are preserved by ordinary
install; legacy configuration is not converted to schema 2. `--force` is not an upgrade.

When skipping releases, review the intervening release notes and configuration
migrations as well as the current preview. A database migration alone does not
validate launcher compatibility, preserved custom profiles or authority contracts.
Check both the immediately previous release and a retained older starting point
that skips intervening releases when qualifying an upgrade; see the
[development compatibility checks](development.md#upgrade-recovery-and-uninstall-trial).

Preserved configuration can still require explicit repair after a bundle or
grammar change. A removed export, field expectation or prompt input is not kept
alive by `@1`; trk must diagnose an unusable reference rather than select a
different role, workflow, landing or bundle version. Update the declaring
manifest, affected routes/defaults/bindings and custom templates deliberately,
then inspect required fields, agent checks/previews and issue dry-run plans
before launching. See
[reference/configuration migration](config-schema-2.md#upgrading-bundle-references-and-configuration).
Do not use `--force` to fix stale references: it is destructive reseeding, not
migration. Saved issues, original named answers and their filing-time order,
legacy descriptions, history and custom resource files remain preserved; no
automatic answer conversion or invented evidence repairs a changed contract.

Preview inspects a locked private copy of the database and WAL/journal. It does not
use migrate-on-open, create/prune backups, refresh skills or Herdr, or change project
files. It works before migrating legacy `[check]` configuration. JSON includes
`database`, `install_source`, `selected_source`, `resources`, `semantic_migration`,
`apply`, and `warnings`; an incomplete source comparison is reported separately
from database readiness.
An available-source report supplies an install command as an argument array, not
an instruction to execute automatically. Review configuration errors before applying.
Finish sessions, stop writers, retain the old binary, back up the entire tracker
directory and restart processes as described below; preview does none of these.

The same preview includes a **schema-2 migration artifact**:
candidate TOML, effective default and required text fields, and old/new plans for
the union of configured, proposed and persisted types. It shows instructions,
template origins, static harness alternatives/argv/models, tool and MCP changes,
workspace, deliverable and landing differences. Legacy deliverable intent and
custom tool-level equivalence cannot be inferred from their names; unresolved
mappings and possible authority broadening require explicit review. In particular,
project-first template shadowing no longer overrides imported bundle templates.
Opt-in `review` proposes the reviewer/notes route, not implementer authority.

New schema-2 issues use repeated `--field name=text` answers, discoverable with
`trk fields`; default selection has the same requirements as explicit selection.
The artifact preserves existing descriptions verbatim and separates conversion:
only an author's explicit, complete valid answers may convert content. Historical
issues need not satisfy new filing fields merely to be read or worked.

`semantic_migration.artifact_version` remains `1`; `apply.supported` indicates
semantic apply support. Source manifests, config/resources, database snapshot,
candidate input and binary identities bind the report to its inputs.

For custom mappings or edits, supply `--candidate FILE`: a **complete proposed TOML
configuration**, not a patch. It is rendered with `.trk/config.toml` as its anchor,
not the candidate file's directory. Preview the candidate, edit it if necessary,
then **rerun preview after every edit before approving**. Missing old per-type
plans require an explicit candidate mapping and an available proposed plan.
Candidate diagnostics or unavailable proposed per-type plans prevent apply.
`--minimal` preserves shared-user inheritance without implicitly activating standard;
unknown-source and directory-seed projects also never acquire implicit standard.
Choose an explicit bundle or manifest when that activation is intended.

Save the **whole JSON envelope** from preview, review every displayed type,
workflow and authority change, then apply that exact report:

```sh
trk upgrade --bundle local --candidate /path/to/proposed.toml --json > review.json
# Read review.json and copy semantic_migration.identities.artifact_sha256.
trk upgrade --apply review.json --accept SHA256 --accept-retained-resources
```

Replace `SHA256` with the exact artifact hash. `--accept` explicitly approves
**all displayed type, workflow and authority changes**, not merely the TOML bytes.
`--accept-retained-resources` acknowledges all retained legacy files whose collisions
are now ignored by bundle resolution. Every resource file is kept: no original
per-file seed receipts exist to authorize cleanup. Matching today's seed or having
install-source metadata does not prove that a file is safe to remove.

Apply infers the selected source and candidate path from the saved artifact;
source flags (`--bundle`, `--from`, `--minimal`) cannot accompany `--apply`.
It refuses missing or incorrect acceptance, tampered reports and stale inputs.
If any reviewed input changes, generate and review a fresh preview rather than
reusing the old approval hash.

Semantic apply writes only `.trk/config.toml`, atomically and with synced backup
and recovery journal under `.trk/migrations/<artifact-sha256>/`. It does not migrate
the database or rewrite issues, history, existing session plans, resource files or
install-source metadata. This directory is not a replacement for a full backup.
Retry the same apply command after interruption: before the config rename,
recovery rechecks freshness; after the rename, retry succeeds if the config still
matches the candidate. Reapplying the same artifact also succeeds while that
candidate remains installed. Do not overwrite subsequent config edits to force
recovery; preview and review the current state instead.

1. Using the **old binary**, finish active sessions, preserve uncommitted work and
   handoffs, and stop any legacy trk MCP servers. Inspect `trk sessions`.
   Replacing a binary does not replace running processes.
2. As the human operator, run `trk queue stop`, then `trk queue status --json`.
   Wait until no runner, supervisor, or condition is active. Stop remote watchers
   on their hosts and any manual one-shot runs too; disabled intent alone is not
   proof that all writers have stopped. Close dashboard observers while replacing
   or restoring state. Older versions without `queue stop` require stopping their
   foreground watchers manually. Do not launch new commands during the copy.
3. Back up the **entire `.trk/` directory**, not just `trk.db`, to a location
   outside it. Retain the exact old binary and record `trk --version` alongside
   the backup. For example, after all writers have stopped:

   ```sh
   project=/absolute/path/to/project
   backup=/safe/path/project-trk-before-upgrade.tar.gz
   tar -C "$project" -czf "$backup" .trk
   cp "$(command -v trk)" /safe/path/trk-before-upgrade
   trk --version > /safe/path/trk-before-upgrade.version
   tar -tzf "$backup"                 # inspect the archive before proceeding
   ```

   Include config, agents, types, prompts, session files, worktrees, logs, and any
   SQLite WAL/SHM files present; do not omit them with a database-only copy.
   Back up project source/uncommitted work separately if it lives outside `.trk/`.
   Shared user resources (resolved by `trk whoami`) and optional Herdr settings
   also live outside `.trk/`; back them up separately if changing them.
   For monorepos or custom `--dir`, copy the actual tracker directory instead.
4. Replace the binary using its [installation channel](#installation). Confirm
   `command -v trk` and `trk --version` before opening any project.

**Before reinstalling or running project commands**, migrate any legacy `[check]`
table in both `.trk/config.toml` and the shared user `config.toml`, if present.
The user directory is `$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise
`~/.config/trk`. Move `interval`, `timeout`, `max_wakes`, `gc`, and `gc_grace` to
`[queue]`, move `verify` to `[run]`, and remove `[check]` entirely. Merge into any
existing destination tables rather than adding duplicate table headers; preserve
user/project precedence. A project override does not hide a user-layer `[check]`.
See [waiting-settings migration](configuration.md#migration-waiting-settings).
`trk install` loads configuration before opening the database, so an unmigrated
`[check]` fails with `config_invalid` before database migrations can run.

Then reinstall in each project, retaining its source where applicable:

```sh
trk install --bundle local
trk install --bundle github
trk install --minimal
trk install --from /path/to/bundle.toml
trk install --from /path/to/team-seed
```

These are alternatives, not a sequence. Ordinary install preserves existing
unversioned configuration as legacy, custom data and resources; it does not migrate
to schema 2 or drop old agents, types or prompts. Source selection alone does not
authorize rewriting existing config; use the reviewed semantic apply above for that.
Do not switch minimal/custom projects to standard just to upgrade. Database schema
migrations are separate from configuration grammar and semantic apply.

Installation refreshes the skill and installed Herdr mods and preserves existing
configuration. Legacy directory copying can add missing source files.
**Do not use `--force` for an ordinary upgrade**: it is destructive, explicit
reseeding of supplied configuration, not a migration of legacy issues or resources.
Back up first and plan any configuration/type conversion explicitly.

Before restarting automation, check a mixed-launcher project deliberately:

- Compare project and shared `launcher.use` and profile definitions with the backup.
  Keep named Rex, tmux, hc, Herdr and custom profiles used by retained attempts;
  selecting a new default must not replace or rename them.
- Inspect `trk show ID --with runs,claims --json` and `trk log ID --json` for
  representative active, waiting, ended and replacement attempts. Retained history
  is inspectable offline, including historical pi-host inbox records through
  `trk inbox ID --json`; inspection does not restore those sessions.
- Verify the original launcher name, recorded address, host and available run
  evidence before probing or delivering. Today's launcher order, a terminal label
  or installation source is not proof of an old attempt's launcher. Missing
  profiles and unknown liveness require inspection and restoration of the verified
  original profile, not fallback, automatic reap or a duplicate launch.
- Preview future runs with `trk run ID --dry-run --json`, then check each selected
  launcher's documented capabilities before real execution. Rex paste delivery
  does not provide inbox acknowledgement/completion or harness-conversation restore
  parity. Preserve work and reconcile uncertain resources before a human chooses
  the normal reopen/relaunch path. Do not reseed, force migration or delete
  unrelated settings/resources to make a compatibility check pass.

Check an existing issue with `trk show ID`, review configuration drift, then restart
harness sessions with the new CLI and migrated profiles below. As the human,
restart the queue with `trk queue start` only when ready for conditions to run.

Commands that open the database for normal read/write access, including `trk list`
and `trk install`, apply pending schema migrations. In contrast,
`trk dashboard --json --wait-change ETAG` opens read-only and requires a current
schema: it will not migrate an older database. Run `trk install` with the project's
original source options (or `trk list` after migrating configuration) before observing it.
Before changing an existing schema, trk creates a consistent `VACUUM INTO` snapshot
in `.trk/backups/` (or `backups/` beside a custom database). A successful migration
prints one stderr line with the old/new SQLite versions and the backup path; JSON
stdout is unchanged. New empty databases and already-current schemas create no
automatic backup or notice.

After a successful migration, its snapshot is named
`trk.db.migration-<timestamp>-<random>.db` and retention advances: trk keeps the five
newest historical automatic snapshots for that database, always preserving that
migration's snapshot even if the clock moved backwards. Manual backups are not pruned.
Failed migrations roll back schema/data changes and replace a separate
`trk.db.migration-pending.db` snapshot, leaving all historical snapshots intact.
Repeated failures keep only this one pending copy; it is refreshed from the current
input on each attempt and removed after a successful migration. While an attempt is
running, its consistent snapshot has an additional `.attempt` suffix.
If snapshot creation fails, migration does not start. Promotion and pruning happen
only after migration commits; a cleanup error is reported but cannot roll back the
committed migration or remove its snapshot.
These database-only snapshots do not replace backing up configuration and other `.trk/`
files. To inspect an old snapshot without migrating it, use SQLite directly, not trk.

`trk backup /path/to/copy.db` is also database-only. It opens the database and can
migrate it first, so it is not a substitute for a pre-upgrade full-directory copy
made with the old binary stopped.

The blocker-mode migration gives every existing issue `blocker_mode = "all"`,
matching the default for new issues. **Readiness changes:** only blockers closed
as `done` now count; previously satisfied abandoned blockers may make open issues
no longer ready. Review those relationships with `trk show ID`. Remove a blocker
only if it is no longer a requirement, or select `trk edit ID --blocker-mode any`
when one completed blocker is sufficient. Abandoned blockers never satisfy
either mode; no blockers leaves either mode unblocked.

Adopting schema 2 is a separate, explicit configuration change, not an upgrade
side effect. Plan the active catalog, required filing fields, routes, compute and
landing before changing `config.toml`; see [schema 2](config-schema-2.md).
Keep a backup of the old configuration and retain legacy definitions/resources
until their issues and consumers have been accounted for. Installation does not
rename issue types, satisfy old review obligations or remove blocker relationships.
Do not treat `--force` as a conversion tool: reseeding does not migrate authored
issues or custom definitions.

This repository's own `.trk/` is existing, untracked project state; do not edit
it as part of a source upgrade.
`trk --version` prints the package version and build commit, for example
`trk 0.1.0 (<commit>)`; see [release steps](development.md#releasing-010).
Running agent sessions keep the binary they started with.

### Migrating agent sessions to the shared CLI skill

trk no longer ships an MCP server, tool executor or issue-scoped tool allowlist.
Managed and unmanaged agents use the same installed skill and CLI. The assigned
issue is a responsibility, not a permissions boundary; use ordinary commands for
other issues, follow-ups and blockers while keeping agent attribution.

Finish active sessions, preserve uncommitted work and handoff notes, and back up
project and shared configuration before updating. `trk install` refreshes the skill
and adds missing files, but preserves existing config and prompt overrides. Do not
use `--force` on customized configuration just to adopt this change.

Loading configuration automatically ignores retired agent `[trk_tools]` and profile
`server_instructions` fields and normalizes recognized old shipped integrations:
omp's skill-hiding overlay and trk-tool-based read-only level, Claude's old strict
MCP isolation and exact trk-tool approval suffix, and Pi's session-directory
override. Models, custom settings and unrelated MCP servers remain intact. Exact,
byte-for-byte old shipped prompts upgrade on load in either configuration layer
and refresh during installation. Customized legacy prompts are preserved and
receive actionable migration errors, not silently rewritten.

Custom read-only/sandbox policies are preserved, not relaxed automatically.
Selecting an incompatible profile fails with guidance to allow shell execution
and writes to the selected `TRK_DIR`. Review customized profiles and prompts using
the steps below; automatic normalization is not permission to delete unrelated MCP.
Managed agents keep inherited identity. Unmanaged agents must establish a stable
`agent:<harness>:<session-id>` using `TRK_ACTOR` or `--as`, rather than accepting the
configured human default; verify it with `trk whoami --json`.

1. Compare project and user harness profiles with the current
   [seed config](https://github.com/rodrigosetti/trk/blob/main/seed/config.toml).
   Remove trk-only `trk mcp` registrations, tool-name allowlists, `trk_args` and
   `trk_tools` template references, `server_instructions`, and any overlay hiding
   the trk skill (`skills.ignoredSkills: [trk]`). Remove legacy agent `[trk_tools]`
   tables. Shipped read-only/none levels are removed: unset old selections or define
   custom levels permitting shell execution and writes to the selected `TRK_DIR`,
   even outside the worktree. Keep actor/project environment and instruction delivery.
2. Update project and user prompt overrides (including included `_rules` templates).
   Replace `get_task`, `add_note`, `report_followup` and issue-less lifecycle calls
   with `trk show ID`, `trk note ID`, `trk create`, `trk close ID`, `trk wait ID`
   and `trk release ID`, using `--json`. Remove `tools` template references and
   instructions forbidding managed sessions from using the skill or CLI. Instructions
   must reach the model through launch instructions/briefing, not server instructions.
3. Human resume is `trk resume ID --message "decision"`; the same waiting agent
   reports an actual unmarked human chat reply with
   `trk resume ID --chat-reply --message "verbatim human reply"`. Honor
   `[wait] chat_resume`, conditionless/same-session checks and wake limits. Do not
   change actor identity to imitate the human or bypass a condition.
4. Inspect old workspace/session MCP files against retained launch records. Remove
   only confirmed generated trk server entries (`trk mcp --issue … --actor …`);
   a server name alone is not proof. Preserve unrelated servers, other JSON fields,
   custom agent `[[mcp]]` entries and registration/plugin arguments needed by them.
   Remove a whole file/plugin only when nothing unrelated depends on it. If ownership
   is uncertain, inspect manually. Restore overwritten user settings from backups.
5. Run `trk install`, `trk agent check --json`, `trk agent preview AGENT --issue ID
   --json`, and `trk run ID --dry-run --json`. Check instruction/briefing delivery,
   launch-cwd skill discovery (including nested projects and issue worktrees), CLI
   environment and preserved unrelated servers. No launch should start `trk mcp`.
   Restart old harness sessions after preserving their work; restart alone does not
   restore an expired claim. Use human resume or a tracked replacement as appropriate.

These are targeted configuration and cleanup steps, not automatic deletion of user
MCP settings. Consult [agent sessions](sessions.md#agent-skill) for skill locations.

### Active sessions during upgrades

Finish active sessions before schema-changing upgrades and preserve their work and
handoff notes. Use a compatible trk CLI after upgrading; replacing an executable
does not update a running harness's cached instructions or configuration.
Before continuing through another command-execution tool, preserve the original
managed environment and verify `trk whoami --json` and
`trk show ID --with runs,claims --json` in that tool's actual execution path.
Confirm the intended tracker, inherited actor/run and current claim/authority
generation. A delayed wake or resume message is not proof that its restored claim
is still current. If authority is absent, stale or replaced, stop assigned work;
do not reclaim the identity or release the replacement. See the installed skill's
managed-session instructions.

A newer database returns `newer_database` with its path, `database_version` and
`supported_version`. These are not the JSON envelope's `schema_version`; trk never
downgrades or resets the database. Install a compatible CLI, inspect `trk show ID
--json`, and use the normal resume or tracked replacement path. Do not reclaim a
launched identity or impersonate a human to recover an expired claim.

### Recovery / rollback

Prefer fixing forward with a compatible binary when project data must retain
post-upgrade changes. `newer_database` means the executable is too old, not that
the database needs resetting. Never edit `PRAGMA user_version` to force a downgrade.

To return to a pre-upgrade state, use the **matching old binary and full backup
together**. Restoring discards subsequent tracker changes from the active copy;
preserve that copy for inspection first.

1. Finish sessions and stop all queue/MCP/dashboard processes as above, using the
   compatible current binary. Do not restore over live SQLite connections.
2. Keep the upgraded directory intact and extract the full pre-upgrade backup at
   the **original project path**:

   ```sh
   project=/absolute/path/to/project
   backup=/safe/path/project-trk-before-upgrade.tar.gz
   mv "$project/.trk" "$project/.trk.after-upgrade"
   tar -C "$project" -xzf "$backup"
   ```

   Choose an unused preservation path. Do not overlay the backup onto the migrated
   directory or leave migrated WAL/SHM files beside a restored database.
   Session/worktree paths can be absolute; this is recovery in place, not relocation.
3. Restore the retained binary to the same channel's installation path (or rebuild
   its exact recorded source revision). Check its version, then use that executable
   to run `trk show ID` and inspect the restored config before resuming.
   Do not open the restored database with the newer binary: that migrates it again.
4. Restore separately backed-up shared settings/Herdr resources if they changed.
   Refresh installed Herdr mods from the matching binary if needed. Restart only
   compatible harness sessions (and legacy MCP servers if required by the old
   binary); review old claims, waiting conditions and worktrees before the human
   starts the queue.

If only an automatic migration snapshot is available, it can recover database
contents, **not configuration or session files**. Preserve the current directory,
stop all processes, and restore the snapshot as `trk.db` without the migrated
database's WAL/SHM companions. Use the binary that matches that snapshot and inspect
configuration compatibility manually. Do not treat this as full project recovery.

### Uninstall

Ordinary uninstall removes the executable, **not project data**. Finish sessions
and stop the queue first; deleting the file does not stop running servers.

If removing the optional Herdr integration too, do it **before** removing trk:
switch to the stock `main` layout, close trk panels, then run
`trk herdr uninstall`. It removes installed mods and unedited layout resources,
preserving personal overrides; see [Herdr cleanup](herdr.md).

| Binary channel | Removal |
| --- | --- |
| Release archive at the path above | `rm "$HOME/.local/bin/trk"` |
| Source installed by `./install.sh` / Cargo | `cargo uninstall trk-cli` |

For a custom archive path, remove only that executable; for a custom Cargo root,
use `cargo uninstall --root /original/install/root trk-cli`. Check `command -v trk`
for other installed copies. Removing a source checkout is separate and unnecessary.

Keep each project's `.trk/` (including its database, config, sessions and worktrees),
shared user resources, and generated project agent skills. Reinstalling a compatible
binary can open that existing state without starting over. No `trk uninstall`
command deletes project data. Removing `.trk/`, shared config, skills, or worktrees
is a separate, explicit data-deletion decision; back up first and review uncommitted
work. Do not use `trk gc` as an uninstall step.
