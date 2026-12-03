## Install and upgrade

### Beta compatibility

trk is beta. The JSON envelope, identified by `schema_version`, and its error codes
are intended to be stable, as is the CLI command interface. Treat `schema_version` as
the JSON API version, not the application version or the SQLite schema version.
Config keys, seed prompts, the database schema across trk versions, and the Herdr
mod may change without notice. Keep backups of `.trk/` before upgrading; do not
assume an older binary can open a database migrated by a newer one.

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

Choose the configuration seed with these install options:

```sh
trk install --list-presets              # local and github; no installation or writes
trk install --preset local             # implicit default: land locally by verified merge
trk install --preset github            # open a GitHub PR and wait for its merge
trk install --from /path/to/team-seed   # use only this directory's files, recursively
trk install --minimal                  # project settings only; inherit shared user resources
```

The built-in `seed/` directory is embedded recursively at build time, so adding or changing
a seed file is picked up by the next build without maintaining a file list. Common files
(`config.toml`, `prompts/_rules.md.j2`, and `prompts/briefing.md.j2`) live at the seed root;
`default_type.txt` supplies the built-in fallback but is not installed.
Both presets install the same implementer, researcher, operator and trk_config agents
and the `change`, `bug`, `research`, `ops` and `trk_config` types, plus their shared
instruction prompts and both landing recipes. `change` is the default and uses an
implementer worktree inside Git (a session directory outside Git); `bug` uses the same agent/worktree with guidance to reproduce first,
record the root cause in a note, and add a regression test. `research` uses the
researcher without a worktree. `ops` uses the operator without a worktree for
running-service operations; it has no type guidance or landing recipe. Its
instructions require before/after evidence, notes before state-changing commands,
and direct in-session approval for destructive or irreversible actions, not `wait`.
Repository fixes become follow-up `change` issues. The operator has full shell
access and a commented MCP example for project cloud/observability extensions,
with none enabled by default. It closes with the operation's outcome and record.

`trk_config` uses its dedicated full-shell agent without a worktree to update only
that project's `.trk` configuration. Before editing, it must verify the primary
checkout is on `main`; it must pass `trk agent check --json` before committing or
closing as done. It commits only changed, already-tracked configuration, excluding
ignored files and unrelated changes; ignored local-only settings need no commit.
It records validation and any commit, then closes directly without a merge, PR or
waiting condition. Source/preset changes remain `change` issues. Existing project
customizations and user-level settings are preserved by normal installation.

The installer also supplies the built-in `.gitignore`.
Preset `landing.txt` metadata selects `merge` for `local` or `pr` for `github` and
is not installed. A preset's files replace common files at matching paths.

`local` needs no review or approval: `[run] verify` is its verification
command, and an empty value skips verification, not the merge. Set it explicitly for
your project. `github` requires GitHub CLI (`gh`) installed and authenticated;
installation warns when `gh` is missing. Authenticate with `gh auth login` before use.

`--from DIR` instead copies a fully resolved install layout directly into `.trk/`, including
nested and binary files, with no built-in fallback or preset selection. Only regular files
and directories are accepted; symlinks and special entries are rejected. Supply your own
`.gitignore` if wanted. A `presets/` directory inside a custom source is ordinary content.
`--from`, `--preset`, and `--minimal` cannot be combined.
`--minimal` writes no project agents, types, or prompts and relies on the user layer;
user-only types are valid for create/edit and follow-ups without local copies.
Same-filename project definitions shadow user files completely.
`--list-presets` cannot be combined with install modifiers. Listing works outside a project;
its JSON data is `{"presets":["github","local"]}`.

Only `config.toml` substitutes install-time markers: `{{EMAIL_LINE}}` becomes the human email
setting (or a commented example), `{{PREFIX}}` becomes `--prefix` or the detected project
prefix, `{{DEFAULT_TYPE}}` becomes the built-in default issue type, and `{{BASE}}` becomes
the TOML-quoted detected base branch. The unquoted `{{LANDING}}` marker becomes the
TOML-quoted landing value selected by the preset; `--from` defaults it to `"merge"`.
Other files are copied unchanged, including template markers.

After successful setup, `.trk/install-source.json` records the seed separately from
user-owned configuration: a built-in preset name, the absolute custom source directory,
or shared `--minimal` mode. `trk whoami` and install results expose `install_source`
with `available`, `unknown`, or `unavailable` status. Missing custom directories and
unreadable or unsupported metadata are unavailable; they never resolve to `local`.
Normal reinstalls preserve the record, including when different source options are used.
Existing or partially installed projects without metadata remain unknown: trk does not
infer provenance from their files or overwrite customizations to reconstruct it.
Only a successful `--force` reseed replaces provenance; do not use it just to fill in
missing metadata. Custom sources must not contain the reserved `install-source.json` path.

### Guided project setup

For interactive setup, opt in explicitly:

```sh
trk install --guided
```

Both stdin and stdout must be terminals. Guided setup rejects `--json`,
`--format json` / `jsonl`, and those values of `TRK_FORMAT`; it cannot be combined
with `--force`, `--preset`, `--from`, `--minimal`, or `--list-presets`.
`--prefix` is supported for a new configuration. Ordinary `trk install`, including
scripted and JSON installs, is unchanged and never asks setup questions, even in a terminal.

Choose tracking only (the default) or running agents. Tracking only skips agent
questions but installs dormant agent/type resources so you can create issues now
and revisit agent setup later. For a new agent setup, trk detects installed harnesses
and available launchers; choose a detected harness and a launcher, or foreground
execution without a launcher. If no supported harness is installed, setup stops
without writing files. Choose local landing or GitHub PR landing, then enter an
optional verification command. It is saved, not executed during setup. An empty
verification command skips verification, **not the local merge**.

The binary installed by `./install.sh` is separate from optional shared user
defaults and each project's `.trk/` database and configuration. Guided agent
setup offers shared resources only when they are usable, including valid agent
routing and an installed harness; otherwise it uses a project-local copy.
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

### Upgrading existing projects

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

Then reinstall in each project, retaining its original source:

```sh
trk install --preset local             # projects using the local preset
trk install --preset github            # projects using the github preset
trk install --minimal                  # projects inheriting shared user resources
trk install --from /path/to/team-seed   # projects using this custom source directory
```

These are alternatives, not a sequence. The source selected **this invocation**
controls which files are added; provenance does not select it automatically.
Plain `trk install` implicitly selects `local`. Even without `--force`, it can add
project agents, types, and prompts that shadow shared definitions. Do not switch a
minimal or custom-source project to a preset just to upgrade.

Installation applies schema migrations, refreshes the agent skill and installed Herdr
mods, adds missing files from the selected source, keeps existing configuration files,
and lists files that differ from the seed. For `config.toml`, only harness-profile
differences count as drift, not project identity or formatting.
**Do not use `--force` for an ordinary upgrade**: it rewrites supplied files but
still does not prune other files.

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

To adopt the new built-in types and landing workflow:

1. Install the chosen preset to add `types/change.toml` and the other missing resources.
   Existing `code-change`, `review`, and `reviewer` definitions/prompts and existing
   issues are preserved; installation does not rename issue types.
2. After `types/change.toml` exists, manually set `[issues] default_type = "change"`
   in `.trk/config.toml`. Existing `default_type` is kept until you change it.
3. Manually choose `[run] landing = "merge"` for local or `"pr"` for GitHub, since
   the existing config is kept. Set `[run] verify` to the desired local verification
   command; an empty value skips verification and no local approval is required.
4. Keep legacy definitions until their issues are migrated with
   `trk edit <ID> --type change` or an appropriate custom equivalent. Consider blocker
   relationships and any review obligations before changing types; migration does not
   remove those blocker relationships. Remove legacy reviewer/review prompts and agents only
   when no remaining types, issues, or templates use them.

This repository's own `.trk/` is existing, untracked project state: use the same
procedure locally rather than editing it as part of a source upgrade.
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
