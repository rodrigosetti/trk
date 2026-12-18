## Install and upgrade

Choose the path that matches your data **before replacing any executable**:

- **New user:** [install the binary](#installation), then [initialize once](#initialize-one-tracker).
- **Project trackers:** keep the working binaries and data intact. A human
  [imports offline](#human-cutover-runbook) or [starts fresh without importing](#starting-fresh-without-importing).
- **Existing per-user home:** follow the [server cutover](#server-cutover) before opening it with a new client.
- **Recovery:** use the [import journal](#interrupted-activation-and-rollback)
  for a cutover or the [full backup](#recovery--rollback) for an ordinary upgrade.

### Beta compatibility

trk is beta. The JSON envelope, identified by `schema_version`, and its error codes
are intended to be stable, as is the CLI command interface. Treat `schema_version` as
the JSON API version, not the application version or the SQLite schema version.
Config keys, bundled public exports, required filing fields, prompt inputs,
authority/workflow contracts, seed prompts and the database schema across trk versions
may change without notice. Bundle changes do not require a new
`@` major and need not retain old exports or prompt behavior. Keep backups of
the complete tracker home before upgrading; do not assume an older binary can open a database
migrated by a newer one.

See the [changelog](https://github.com/rodrigosetti/trk/blob/main/CHANGELOG.md) for release changes and the
[release steps](development.md#releasing-trk) for version and tag details.

### Try the tracking CLI

From a **human shell outside a managed session**, set `candidate` to the
absolute path of the unpacked candidate. Keep `PATH`, your normal home,
coordinating CLI and supervision unchanged. This trial creates a fresh
installation and skill under a disposable home only.

```sh
(
  set -e
  export HOME="$(mktemp -d)"
  export TRK_HOME="$HOME/.trk" TRK_ACTOR=human:trial@example.org
  cd "$HOME"
  "$candidate" install
  "$candidate" whoami --json
  "$candidate" server start
  trap '"$candidate" server stop' EXIT
  "$candidate" create Trial --id 00001 --type research \
    --field 'question=How does the candidate behave?' --field 'scope=Local trial'
  printf 'Trial note\n' | "$candidate" note 00001 -
  "$candidate" show 00001 --with notes --json
  "$candidate" log 00001 --format jsonl
)
```

Check that `whoami` shows the disposable home and that the note appears once.
Leaving the subshell stops only the trial server and restores your environment.
If interrupted, use the printed trial home and the same candidate to check
`server status` and stop it. No live data or executable needs restoring.
For actual replacement follow the [human cutover runbook](#human-cutover-runbook).

### Try the web dashboard

Use a build with `dashboard --no-open` and console generation 10
(local API v1, OpenAPI 1.12.0, private protocol 4), using the current per-user SQLite **31** home and JSON schema
14. Check `--version` against the candidate revision and `dashboard --help`
for `--no-open`; older 0.1.0 builds are not equivalent. Use a current
desktop browser. The executable includes the UI; no Node, separate frontend,
extension or internet connection is needed to browse. Launching requires a
configured [launcher and harness](launchers.md).

1. Keep your coordinating CLI and `PATH` unchanged. Unpack the matching
   archive separately and set `candidate` to the **absolute path** of its
   `trk`. For a clean trial, use a subshell, set `HOME` to a new private
   directory and `TRK_HOME="$HOME/.trk"`, export both and run
   `"$candidate" install` once. Do not try a new executable on an older
   installation; even a read can resume enabled automation.
2. In a terminal run `"$candidate" dashboard` (optionally `--repo PATH`).
   It starts the [local server](json.md#local-api) in the background if
   needed, then exits. Inspect with `"$candidate" server status`. Stop
   incompatible owners with their own binary's `server stop`, or Ctrl-C
   in the original terminal for older foreground builds.
3. Verify the printed `http://127.0.0.1:PORT/` address in the browser.
   Paste the **separate one-use code** within 60 seconds. On a machine
   without a desktop opener, use `"$candidate" dashboard --no-open` and
   open the printed URL manually on that machine. Only the URL goes to
   stdout. The code is shown only when stderr is a terminal. Don't log
   terminal output or paste the code into a URL. A paired page can use
   the [local write API](json.md#local-api) as the configured home user.
   Reloading the paired tab keeps it connected while the session is valid.
   Both dashboards require pairing after 24 hours without interaction, a
   server restart or opening an independent tab. Background refresh and an
   open event stream or terminal do not keep the session active. For a fresh
   code, run the same command in another terminal.
4. Look for **Live**. Filter by repository, epic, type, priority, status or
   tag. Check several values to match **any** of them; different filters
   apply together. Counts show matches under the other filters and search.
   Choose **All** in a filter to clear that restriction, remove individual
   labels, or **Reset filters** to return to active work. The board includes
   closed issues in an epic or configured view by default; choose **All
   statuses** to include them everywhere or **Active only** to hide them.
   Repository selections limit epic choices to those with members in any
   selected repository, including closed issues. Changing repositories drops
   only epic selections that no longer apply.
   Press `/` to search visible work, `j`/`k` to move and Enter
   to inspect. `Ctrl`/`⌘`+`K` searches all issues and commands; enter `#` followed
   by an exact ID to find it even when it's closed or outside your filters.
   Press `?` for shortcuts. In issue detail, open **Dependency graph** to
   explore prerequisites, dependents and unresolved blocker paths without
   losing your work filters. `Esc` backs out of the graph or issue, and browser
   Back retraces followed links. Open the **Epics** tab for installation-wide
   descriptions and issue counts, including empty epics. Active counts include
   open, claimed and waiting work, but not closed issues. **Show archived**
   reveals archived epics. An epic link opens **Issues** with only that epic
   selected, including closed history. Press `E` for the quick picker; the
   filtered board shows progress and reports abandoned work separately.
   **Saved views** runs your configured `@view` queries. Save a named set of
   work filters in the browser to reopen it without changing trk configuration.
   Filters narrow the work list without hiding graph edges. Issue URLs include the selection,
   not authorization. Notes and history follow CLI changes; a disconnected
   view retries and resyncs. After server restart use its new address.
   To receive desktop alerts for new attention items, turn on **Desktop
   notifications** and approve the browser prompt. Alerts link to the issue
   and are enabled only for that tab; opening or reconnecting the tab does
   not resend alerts for attention items it already showed.
5. **Try writes in the disposable home first.** Check the paired identity.
   If read-only, set `[user] email` in that home's `config.toml`, run
   `"$candidate" server stop` and reopen. The launching shell's actor is
   not the browser user. Changes are real and can make work eligible for
   existing automation.
   On **Epics**, use **New epic** to create a group for issues across checkouts.
6. Use **New issue** with a repository filter active. Leave the checkout
   blank to file independent work. For checkout work, review the primary
   checkout's `.trk/config.toml` first: selecting a path trusts that file,
   even if ignored, including executable instructions for later automation.
   Choose **Trust and load**, check the primary path, type and named fields.
   Preview, then confirm. Compare `"$candidate" show ID --json` and
   `"$candidate" log ID --json` using the exact new ID.
7. Try **Edit issue**, add a note, link or blocker, and claim and release
   your own test issue. Only blockers closed as done count toward all/any.
   Changing type replaces answers; copy any needed legacy text before
   converting it. Closing as abandoned does not satisfy a blocker.
8. **Recover without repeating a write.** A stale revision means someone
   else changed the issue. Compare the current values with your draft,
   reconcile differences and preview again. Reload the catalog if it changed.
   If denied, check the paired user and current claim; there is no force
   override here. If the reply was lost, keep the tab open and choose
   **Retry same request**. Don't file again or repeat it through the CLI.
   Reloading loses in-memory drafts and retry information. If the tab or
   server is gone, inspect the list, issue and actor history before deciding
   what remains; see [API recovery](json.md#sessions-and-writes).
9. **Sessions:** on a ready issue, choose **Preview launch**, select a profile,
   then **Check destination**. For Rex, review which named project session will
   be created or reused. Review the primary checkout, workspace and landing
   before trusting the plan. **Launch session**
   starts real work. The resulting link selects this attempt even if a
   later run replaces it. Sending text never restores a claim. Use **Resume
   session** only to authorize the original live waiting agent to continue.
   [Session controls](json.md#session-controls) require a paired human operator.
   **Terminal** gives **shell-equivalent access** to the existing Rex pane
   and scrollback. Pair only a device you trust with that access. Check
   [supported versions](launchers.md#browser-terminal) and complete the
   [terminal release check](development.md#terminal-release-check) in isolation
   before cutover.
10. **End the trial:** close the tab and run `"$candidate" server stop`.
    This does not undo writes, disable automation or end launched sessions.
    For a migrated home use [recovery](#recovery--rollback), not a binary swap.

**Readiness evidence:** the [packaged browser trial](development.md#web-console)
passed on macOS arm64 with Chrome 158 at 1200×840 and 340×680. It covered
a clean install, missing opener, pairing, live CLI writes, offline resync,
issue links, keyboard navigation, untrusted text and unchanged storage and
automation on launch. Repeat it for the archive you plan to ship. This
does not authorize a live binary replacement.

### Private HTTPS with Tailscale

**Warning: pairing can authorize code execution on the tracker host.**
`trk dashboard --tailscale` gives a paired phone or laptop the **same
dashboard access as local**, including shell-equivalent **Terminal** access,
not a read-only share. With `[user] email` in the home's `config.toml`,
every device pairs as that human. Without
it, pairing is read-only. Check `trk dashboard --help` for the warning;
older builds offered only a reader. The ordinary dashboard and `server run`
stay local and don't need Tailscale.

1. Sign both devices into Tailscale. Put a current `tailscale` CLI on
   the tracker machine's `PATH`. Enable MagicDNS and HTTPS certificates
   in the tailnet. Certificate issuance puts the machine's DNS name in
   **public certificate transparency logs**, not the dashboard contents.
2. Restrict tailnet grants or ACLs to trusted devices and **TCP 8444** on
   this machine. Check for broader rules, including a default allow-all
   policy. Don't enable Funnel, forward this port or put another proxy
   in front of trk. Reserve this HTTPS origin for trk; don't reuse an
   origin where another app might have installed a service worker.
3. In a private terminal on the tracker machine run
   `trk dashboard --tailscale --no-open`. Leave it running. Without
   `--no-open`, trk also tries to open the URL on that machine.
   Open the **exact** printed `https://machine.tailnet.ts.net:8444/`
   address in a current browser connected to the tailnet. Don't bypass
   certificate warnings. Transfer the separate terminal code privately
   and enter it within 60 seconds. Only the URL goes to stdout.
4. Check **Live** and the displayed permission and identity before acting.
   Reloading the paired tab keeps it connected while the session is valid.
   For another device, an independent tab or expiry after 24 hours of inactivity,
   repeat the command in another private terminal for a fresh code on terminal stderr.
   Local codes won't work. After changing the configured identity or
   upgrading from a reader-only build, stop the original owner and restart
   before pairing again. Existing codes and sessions never gain permissions.
5. **Stop** with Ctrl-C in the first terminal. This ends remote sessions
   and the foreground [Serve](https://tailscale.com/kb/1242/tailscale-serve)
   proxy, independently of the local dashboard. After a crash or forced
   kill check `tailscale serve status` and stop any surviving foreground
   Serve process for that target before reusing the port. Don't reset
   unrelated services.

**Trust boundary:** Serve terminates TLS and forwards over loopback.
Tailnet membership isn't authentication to trk. Anyone who can reach this
origin and obtain a code or bearer can use its authority across the **whole
installation**, including other repositories and independent work. Filters
like `--repo` only change the view. Trust the host, OS account, Tailscale
operator and every paired device. Never share a code with a viewer who
shouldn't have your permissions.

Issue edits can make work eligible for existing automation. Selecting a
checkout trusts its primary `.trk/config.toml`, including executable
instructions. Review it before **Trust and load**. The same precautions
apply to agent launch and steering wherever the local dashboard offers
them: review the destination, workspace and confirmation before proceeding.
Stopping the dashboard doesn't undo changes, stop launched work or erase
copied data.

**Troubleshooting:** check `tailscale status`, DNS resolution on the
viewing device, HTTPS certificate eligibility and tailnet policy. If
Serve is denied, ask the administrator to grant the necessary local
Serve permissions; don't run trk as root. Check `tailscale serve status
--json` for conflicting Serve or Funnel configuration on 8444 and stop
the conflicting owner first. trk won't take over an existing route or
fall back to public or plaintext access. If Serve exits, rerun the command
and pair again. If no code appears, rerun without redirecting stderr.

### Installation

If this machine already runs project trackers, **do not run the replacement
commands below**. Stage a separate executable and follow the
[human cutover runbook](#human-cutover-runbook).

The binary, per-user tracker home and shared agent skill
are separate. There is no self-updater. Use the same binary channel for upgrades
and removals, and check `command -v trk` and `trk --version` afterward so another
copy on `PATH` does not hide the replacement.

#### Release archives

Download from [GitHub Releases](https://github.com/rodrigosetti/trk/releases).
Published archives support arm64 macOS 15+ and x86-64 Linux with glibc 2.35+
(Ubuntu 22.04+); other systems need a source build. Git, Rust, Herdr and an
agent harness are not needed just to track issues with a prebuilt binary.

Choose a release that explicitly supports the **per-user tracker**. Earlier
project releases (including `v0.1.0`) use different storage and commands.
Check the release notes and build commit, not just the version number.
If no such archive is available, [build the reviewed source](#source--cargo-installation).
For either download example set the shell variable `version` to the selected
release number **without** `v` and use a new, empty download directory.

The release's shell installer detects the platform and requires an explicit version
(with or without `v`), including for a reinstall or update. Inspect it first:

```sh
set -eu
: "${version:?Set version to the reviewed per-user release number}"
url="https://github.com/rodrigosetti/trk/releases/download/v$version"
curl --fail --location "$url/install-release.sh" -o install-release.sh
less install-release.sh
sh install-release.sh --version "$version"
```

It selects the archive's exact entry in the release `SHA256SUMS`, verifies the
download **before extraction**, then installs `~/.local/bin/trk` and publishes
the matching agent skill at `~/.local/bin/.trk-package/skill`.
Requires `curl`, `tar`, and `sha256sum` or `shasum`; Linux must have glibc 2.35+.
Use `--bin-dir /absolute/per-user/bin` for another destination. It prints the
destination, shell-only PATH guidance, and the exact package removal command.
It never uses sudo, edits shell rc files, executes `trk`, initializes a tracker,
migrates data or changes Herdr settings. Failed downloads, checksums or
incomplete archives leave the previous package intact.

For an update, finish active sessions and follow the backup/upgrade procedure
below **before** repeating the installer with the new explicit version. The
installer itself never opens your tracker. Checksums share the release's trust
boundary; they detect corruption, not an independently authenticated publisher.
The downloaded installer is code: review it before running. There is no
unversioned “latest” selection.

Alternatively, install just the executable manually in an empty download
directory. A standalone executable uses the embedded skill, not package upgrades:

```sh
set -eu
: "${version:?Set version to the reviewed per-user release number}"
target=aarch64-apple-darwin
# Linux x86-64: target=x86_64-unknown-linux-gnu
archive="trk-$version-$target.tar.gz"
url="https://github.com/rodrigosetti/trk/releases/download/v$version"
curl --fail --location --remote-name "$url/$archive"
curl --fail --location --remote-name "$url/SHA256SUMS"
awk -v name="$archive" '$2 == name { print }' SHA256SUMS > selected.sha256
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
backup procedure below**; it does not initialize a tracker.
For automatic skill upgrades, use the shell installer instead of this procedure.

#### Source / Cargo installation

From a human terminal in the reviewed checkout (Rust, Cargo, Git, tar and
Python 3.9+), run:

```sh
./install.sh
```

This stages a locked release build separately, then publishes the executable
in `$CARGO_INSTALL_ROOT/bin`, otherwise `$CARGO_HOME/bin` (default
`~/.cargo/bin`). If you configured Cargo's `install.root`, export the matching
`CARGO_INSTALL_ROOT` explicitly. Check `command -v trk` and `trk --version`.
Do not mix release packages and source installs. With an empty home and no
previous binary, [initialize once](#initialize-one-tracker) with `trk install`.
The script does not choose a new tracker or configuration for you.

**Existing per-user home:** keep the original executable in that destination
and select the original absolute `TRK_HOME`. Suspend external starts, close
clients (including remote dashboards), and finish sessions, handoffs and
uncertain work first. Ordinary reads can start a server and run enabled
automation. Review [stop and back up](#stop-and-back-up)
for resources outside the home, including Git metadata, custom guidance and
launcher settings. Review the stored checkout paths and their trusted manifests.
Keep other clients out until finished. Do not use a direct `cargo install
--force` to upgrade: it can discard the only CLI able to stop the old server.

1. `./install.sh` stages the release before any downtime. It checks the old
   owner and, if running, inspects sessions, worker attempts and queue activity
   before stopping **only the server**. It never starts or stops the queue or
   workers, changes their options or rebinds destinations. A stopped server
   stays stopped even with enabled automation.
2. Keep the printed private `~/trk-before-upgrade.*` directory. It contains
   the matching `trk`, original server status (`intent.json`), database backup,
   stopped home archive and checksums. The archive omits only the top-level
   `$TRK_HOME/worktrees` tree. The installer leaves those checkouts, including
   uncommitted files, untouched at their existing paths. Use a separate
   [full offline backup](#stop-and-back-up) if you need to recover from loss of
   the home or worktrees. While offline, inspect `review.json`, including the
   database, `offline_blockers`, activity, resources and representative plans. Don't
   run ordinary commands such as `whoami` or `worker list` during review. Compare
   trusted contexts, defaults and launcher profiles against your prior plans.
   Only type `upgrade` if compatible. A supported SQLite migration (including
   **30 → 31**) is part of this confirmation. The script checks durable owners
   and unfinished effects on a private, unmigrated snapshot while both listeners
   are fenced. A null `activity` is **not** clearance. Unresolved plans, changed
   inputs, unknown sources or unsupported storage stop the upgrade. No semantic
   migration is accepted.
3. After replacement the script runs plain `trk install` offline to apply the
   storage plan and refresh shared guidance. It checks `install.json` and a
   fresh `after.json` for the same home, existing data, unchanged configuration,
   current storage and preserved automation intent. For migrations it also
   compares the new automatic snapshot in `backups/` and migrated rows with
   the manual database backup. SQLite reads committed WAL pages on a private
   copy, without checkpointing the original or changing its sidecars. Keep
   both backups. It preserves custom skills and links;
   inspect warnings and [refresh stale guidance](#refreshing-stale-generated-guidance)
   separately. For a previously running server, type `restart` only when ready
   for enabled workers and gates (including merges) to run immediately. The
   server owns resumption. Pair dashboards again after restart.

**Source recovery:** if interrupted, keep `.trk-upgrade-pending` beside the
destination executable and the private directory it names. Never delete the
marker to force a retry. Check `intent.json` against `--version` and `server
status` in the same home. Do not use ordinary reads until it is safe for
automation to run.

**Pre-replacement retry (including a refused 30 → 31 review):** after the
last session and landing have finished, exclude other installers, clients and
new admissions. From the updated primary checkout in a human terminal:

```sh
export TRK_HOME="$HOME/.trk"  # use your original absolute path if different
old="${CARGO_INSTALL_ROOT:-${CARGO_HOME:-$HOME/.cargo}}/bin/trk"
command -v trk
"$old" --version
"$old" server status --json
```

Require the original destination, matching old build (for example `9f8145e057`,
protocol 3, storage 30), queue and worker intent. Leave the marker and prior
backup in place. Run `./install.sh`. It checks the archived binary, checksums,
home, intent and pre-replacement review, then takes a **new** backup and review.
The old pending review was refused before replacement; it never authorizes
apply. Check the new directory and `review.json` (`30 → 31`, supported, no
admission error, `offline_blockers: []`, no unexpected plan changes). Type
`upgrade`, then `restart` only after successful verification if prompted.
An already stopped server stays stopped. Check `"$old" server status --json`
at the same destination for storage 31 and original intent. If running,
check `trk queue status --json` and `trk worker list --json`. No separate
migration, queue enable or worker enable is needed.

**Post-publication verification failure:** `publishing`, `install.json` or
`after.json` means this is not a pre-replacement retry. If the new binary was
published and `after.json` reports current storage, the main database header
can still show the old schema: the committed migration may be in `trk.db-wal`.
Keep the server stopped and preserve `trk.db` and its sidecars together, both
database backups, the marker, the recovery directory and the matching binaries.
Do not rerun the installer, delete sidecars or force a checkpoint to make the
header look current. With clients and installers excluded, inspect a private
copy of the database and WAL together using SQLite (not immutable mode on the
main file alone). Verify the target schema, integrity and foreign keys, and
compare the pre-existing tables and rows with **both** backups. Reconcile the
saved review and automation intent with offline status from the matching new
binary. Leave the server stopped if anything is inconsistent or unverified.
Only restart a previously running server after verification and explicit
operator consent; enabled work can run immediately.

**If refused:** a missing `install.json` alone does not prove a safe retry.
An active installer, incomplete or mismatched evidence, `publishing` or an
install receipt requires investigation. Check both directories if the new
one contains `previous-pending`. Before replacement
use the old CLI; afterward use the new one. For exit 4 or an unknown owner,
recover its exact matching build and use that build's `server status`, `server
logs` and `server stop`; never kill a PID or delete runtime files. Resolve active
work and check the failed step before continuing. A partial restart may already
have launched work. If the original server was running, restart it with
`server start` only once safe. If an enabled queue stays down, check `server
logs` and, once running, `queue status` and `worker list`. Older binaries
without automatic resumption need operator recovery; the installer reports
this as incomplete rather than issuing new enable commands.
For rollback, use the matching old executable and stopped home archive together.
Follow [offline recovery](#recovery--rollback), including the source archive
step that returns the existing worktrees to their original paths. The archive
does not recover missing worktrees. Move the pending marker into the recovery
directory only after reconciling intent and verifying the installation.

**Retire the old local merge hook:** run `./install.sh --remove-legacy-hook`
to remove it without building or controlling services. A normal attended
install does this too. Git hook invocations are refused. Before updating an
older checkout, the equivalent immediate command there is:

```sh
hook=$(git rev-parse --git-common-dir)/hooks/post-merge &&
test ! -L \"$(dirname \"$hook\")\" && test -f \"$hook\" && test ! -L \"$hook\" &&
test \"$(shasum -a 256 < \"$hook\")\" = '96255c4a80bb8747af999c51260271f0c31e22f8388ea21f5d4825fe5deeea34  -' &&
rm -- \"$hook\"
```

Only the exact legacy shared hook qualifies. Leave custom hooks and
`core.hooksPath` alone; review any other automatic installer separately.

#### Previously installed Herdr panels

The launcher needs no mod. The new binary leaves old panel files and keyboard
overrides untouched. Switch to the stock layout and follow the
[manual cleanup steps](herdr.md) without closing underlying sessions.

#### Initialize one tracker

For a **new** installation, use a human shell with an absolute `HOME`.
The default tracker home is `~/.trk`. To choose another one, set
`export TRK_HOME="$HOME/trk-sandbox"` **before** setup. Use a new or empty
directory, not a checkout's `.trk` or the path to a database file.
Run this once from any directory, including outside Git:

```sh
trk install
trk whoami --json
```

This creates `config.toml`, `trk.db` and the `home-version` layout marker
in the selected home and sets up the [shared agent skill](#refreshing-stale-generated-guidance).
Check `data.home`, `data.db`, `data.actor` and `data.skill`. Setup uses the
global Git email, not the checkout's identity. If the actor is missing, edit
the existing `[user]` section of `config.toml` to set `email` to your address,
then check again before filing. Setup leaves `[run] base` unset for runtime
detection. No checkout changes, database discovery or repository registration
are needed. Ordinary reads do not initialize a missing tracker (`not_installed`).

Use a nonempty, absolute `TRK_HOME` across shells, services and directory
changes. A relative value resolves against each invocation's working directory;
managed processes retain the resolved absolute home. Paths shown here under
`~/.trk/` refer to the selected home instead. It owns configuration, the
database, sessions, default worktrees, checks, receipts, backups and queue
files. The shared skill remains under `HOME`; isolate `HOME` too for tests.

Repeat setup preserves a complete installation. It refuses partial or
unrecognized nonempty homes; inspect and back them up rather than clearing
them. There is no `install --force` reseed. If you have project databases,
old selectors or legacy user settings, [review migration first](#upgrading-existing-projects).

With the default standard catalog, try a real question:

```sh
trk fields --json
trk create "Compare embedded databases" \
  --field question="Which database meets our latency target?" \
  --field scope="Compare SQLite and DuckDB on small local datasets." --json
trk list 'repo=none' --json
```

Omitting `--repo` files independent work **even inside Git**. The default
here is `research`. Use the complete, prefix-free `data.id` as a string:
if it is `04kq7`, run `trk show 04kq7`, not `trk show 4kq7`. Keep leading
zeros and never add a checkout name. Use `#04kq7` for a mention in prose.

To file against Git, review the primary checkout's optional `.trk/config.toml`
and its imports **before selecting it**. Selection automatically trusts them,
even if ignored by Git; there is no approval prompt. From that checkout,
`trk fields --repo . --json` shows the repository default (normally `change`).
Pass `--repo .` or `--repo PATH` again on `trk create`, including follow-ups.
Linked worktrees use the primary checkout; another clone is distinct.
`trk list` and `trk ready` span the installation. `--repo PATH` on those
commands filters the view, not the [one dependency graph](issues.md).
An issue command such as `trk run ID` uses the stored association from anywhere.

Tracking only requires no launcher or authenticated harness. When you choose to
add agent execution, follow [Your first managed run](first-managed-run.md) for
the qualified local Rex/native harness path, human onboarding and an inspected,
verified local landing. This is optional; installation alone starts no agent.

The following are **alternatives** to plain setup, not steps to run in order.
`--bundle` selects a composition of `builtin:standard@1`, not a separate bundle:

```sh
trk install --list-bundles              # local and github; no writes
trk install --bundle local              # implicit default: verified local merge
trk install --bundle github             # GitHub PR delivery
trk install --from /path/to/bundle.toml  # custom.compositions.local
trk install --minimal                   # schema 2 and identity only
```

Source options are mutually exclusive; `--list-bundles` cannot be combined with
install modifiers.
New normal installs write user settings together
with `schema = 2`, `use = "std.compositions.local"` (or `.github`), and
`[imports] std = "builtin:standard@1"`. No standard agents, types, prompts or
harness adapters are copied into the tracker. The grammar version `schema = 2`
is independent of the standard bundle's public API version `@1`.
Imports expose names; only `use` activates a composition.
Detection persists available `[launcher] use` and profiles, and selects
`[compute] default` for the first detected harness (`std.compute.normal`,
`normal_claude`, `normal_codex`, or `normal_pi`; OpenCode uses a local profile
without reasoning). With no detected harness, the composition default remains
and installation warns to edit `[compute] default`.

For a fresh built-in install with a detected native default harness,
setup can discover an already-running local Rex without
starting it. After re-attesting its explicit Unix endpoint and checking API 31+
and required creation/lifecycle capabilities, it places profile `rex` first and
retains supported legacy profiles. This is a preference, not a Rex requirement:
Herdr, hc, tmux and custom profiles remain supported for new managed runs with
their own capability limits. Neither standard composition requires Rex.
Existing configuration and launcher order stay unchanged.

Before enabling managed runs or workers, inspect the selected launcher profile,
the explicit local endpoint for Rex, and the headless process environment.
Capability detection is not harness authentication or permission approval.
Changing selection affects new runs, not historical sessions. See
[launcher profiles](launchers.md).

Tracker configuration must use `schema = 2`. Unversioned and
other grammar versions are unsupported, including with `--minimal`. Convert
configuration deliberately before using this binary; setup never imports or
converts unsupported configuration.

Both compositions activate eleven types. `change`, `feature`, `bug`,
`refactor`, `optimization`, `performance` and `cleanup` require a repository
and route to `implementer` with the repository-change workflow. Only these
get local/PR landing. `research` and `plan` use researcher and planner with
notes delivery; `ops` uses operator with service-operation delivery;
`trk_config` targets the user or repository manifest. Those four permit
independent work, with a private session workspace instead of a Git branch.
The default is `research` without a repository and `change` with one.
`review` and `reviewer` are public building blocks, not automatically activated.
See [the standard catalog](config-schema-2.md#packaged-standard-compositions).

`local` needs no review or approval: `[run] verify` is its verification
command, and an empty value skips verification, not the merge. Set a
checkout-specific check in that primary checkout's `.trk/config.toml`.
`github` requires GitHub CLI (`gh`) installed and authenticated;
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

`--from` requires an explicit TOML bundle manifest, not a directory seed. No
recursive directory copy or implicit manifest discovery occurs. Copied legacy
agents, types and prompts are not a compatibility runtime: declare resources
explicitly in schema-2 configuration or imported manifests.
`--minimal` writes explicit `schema = 2` and identity settings only,
without inheriting another config. It neither deletes existing resources
nor implicitly activates standard. Configure explicit catalog resources before
managed launches.

After successful setup, `~/.trk/install-source.json` records provenance separately
from user-owned configuration. New built-in provenance has `kind = "bundle"`,
`name = "builtin:standard@1"` and `composition = "local"` or `"github"`.
Custom manifest provenance has `kind = "manifest"`, an absolute `path` and
`composition = "local"`; minimal mode records `kind = "shared"`.
Old `preset`/`custom` metadata is not a supported provenance format: it reports
`unavailable`, not a converted bundle/manifest source. Missing metadata reports
`unknown`; malformed or unsupported metadata reports `unavailable`.
`trk whoami` and install results expose this `install_source` status. Missing
sources never fall back to local. Ordinary reinstalls preserve the record,
including unsupported old metadata. An explicit upgrade preview source does not rewrite it.

### Guided setup

For interactive setup, opt in explicitly:

```sh
trk install --guided
```

Both stdin and stdout must be terminals. Guided setup rejects `--json`,
`--format json` / `jsonl`, and those values of `TRK_FORMAT`; it cannot be combined
with `--bundle`, `--from`, `--minimal`, or `--list-bundles`.
Ordinary `trk install` never asks setup questions, even in a terminal.

Choose tracking only (the default) or running agents. Tracking only skips agent
questions but activates the dormant standard catalog so you can create issues now
and revisit agent setup later. For a new agent setup, trk detects installed harnesses
and available launchers; choose a detected harness and a launcher, or foreground
execution without a launcher. If no supported harness is installed, setup stops
without writing files. Choose local landing or GitHub PR landing, then enter an
optional verification command. It is saved in the **user** configuration, not
executed during setup. Only enter a command appropriate across repositories;
put checkout-specific commands in the corresponding primary checkout instead.
An empty effective command skips verification, **not the local merge**.

Before applying anything, trk previews the target files and shared agent skill.
The final `Apply setup? [y/N]` defaults to no and
requires `y` or `yes`. Enter `q` at any question to cancel; EOF also cancels.
Cancellation writes nothing. On reruns, existing configuration bytes and custom
resources are preserved rather than rewritten; after choosing the mode, setup
skips the new-configuration questions and goes to preview and confirmation.
Successful setup suggests a `trk create` command. Replace the sample text
with real answers. For a launch preview, pass the returned ID explicitly:
bare `trk run --dry-run` can select unrelated ready work.

Choosing an agent and launcher is setup, not proof of an unattended lifecycle.
Complete the [first managed run](first-managed-run.md) before enabling workers
or automatic landing. Foreground is an attended alternative; `--print` only
prepares a claimed run and does not start it.
Guided agent setup offers launcher choices explicitly; tracking-only setup does
not probe launchers.

### PR gate default migration

The standard `pr-merged` gate defaults to `completion_policy = "pr_level"`.
Newly selected and accepted contracts trust the human merge decision for the exact
bound PR, including a rebased or force-pushed final head. Repositories requiring
revision continuity must plan the migration before upgrading: with the updated
binary, configure `strict_ancestry` on a derived standard gate and select its
landing before launching new sessions or accepting new waits. Binaries predating
this policy do not support the key. No custom executable or broker is needed.
Review the [policy configuration](config-schema-2.md#pr-completion-policy)
and [existing-wait migration](waiting-and-queue.md#pr-completion-policy-and-existing-waits).
Previously accepted waits keep their pinned contract; live sessions are not
silently rebound to a new policy.


### Upgrading existing projects

Already using a per-user home? Skip to [ordinary upgrades](#upgrading-the-per-user-installation).

**Project trackers require offline import, not a binary upgrade.** Keep each
original binary, project tracker and its resources together. Do not point
`TRK_HOME` at a project database, copy it into a new home or replace its CLI.
`trk install` does not find or import projects. Use the separate offline
import commands below. Quiesce all writers and retain consistent SQLite
backups and complete archives of sources and destination.
Review old checkout-local skills for stale instructions; setup won't remove them.
Use the [human cutover runbook](#human-cutover-runbook) for the switch,
including self-hosted upgrades. See [offline planning](#planning-an-offline-import)
for the plan format.

Both `--dir` and inherited `TRK_DIR` are rejected. Don't strip them from a
running session to bypass the error. Finish with the matching CLI. For new
shells and scripts, remove old selectors after reviewing the destination and
use `TRK_HOME` only for a per-user installation.

Setup checks for `config.toml` in the old effective user directory:
`$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise `~/.config/trk`.
Finding it blocks fresh setup and warns on a repeat. Inventory the reported
sections, imports, prompts and handlers; preserve the whole directory and
relative paths. **Do not move settings used by a live project.** After draining
and backing up every dependent installation, archive the old config outside
the effective legacy path. Initialize the empty destination, then merge only
reviewed schema-2 settings into its `config.toml`. Rebase relative references
to preserve their targets. Neither setup nor import inherits those settings.
Compare effective fields, agent checks and dry-run plans before launching.

#### Starting fresh without importing

If you deliberately want an empty tracker, first follow
[steps 1–3 of the human runbook](#human-cutover-runbook) for the installations
you are retiring. Keep their archives, compatible tools and history offline.
Use a separate empty home and the [new setup procedure](#initialize-one-tracker);
do not reset, delete or point at an existing database. If the default home is
occupied, select a different absolute `TRK_HOME`. Repeating `install` does not
clear a tracker.

Review legacy settings and shadowing skills as above. Before selecting any
old checkout, inspect its configuration and resources: an old project manifest
is not necessarily a valid or safe repository overlay. Preserve the originals
and reconcile unsupported or installation-only keys before use. Starting fresh
creates **no** historical ID mappings and transfers no claims, waits or worker
authority. Do not run both trackers for the same work. To bring history over
later, plan an offline import into the now-populated destination.

#### Planning an offline import

From a new human shell with the staged per-user CLI and an installed destination
(the example assumes the default home and the staged executable first on `PATH`):

```sh
export TRK_HOME="$HOME/.trk"
trk import plan ~/Code/api ~/Code/web --output ~/trk-review --json
```

Supply each project root, `.trk` directory or `trk.db` explicitly. No home
search is performed. A configuration-only `.trk` is **not** an import source.
A detached database outside `.trk` is archival input,
not evidence of a checkout. The review directory must be new, outside tracker
directories, with an existing parent. Keep it private: the report contains
paths, settings and historical identifiers. Project SQLite versions 26–29 are
checked against the project layouts. Forward migrations run on private copies
only, including committed WAL data. Unsupported storage and TOML are separate
findings; keep the matching binary, never edit a version marker.

Check `destination.contains_work` and each source's `association`. A normal
Git source retains its checkout association for all issues, including research.
Non-Git work has no repository and does not inherit the old project catalog.
Missing checkouts with operational work, nested trackers, shared checkouts or
incompatible active types require reconciliation before a new plan. Never
substitute a clone with the same name or remote, fabricate a checkout, or
turn a branch obligation into notes. Closed history needs no new filing answers.

Read `plan.json`. `inspection_only` means one or more blockers remain, even
though the inspection succeeded. Resolve live claims, sessions, supervisors,
executable waits and interrupted publication with the original tools. Reconcile
duplicate sources, conflicting identities, nested catalogs, missing checkouts
and unresolved dependencies. Review type, launcher, worker, verification and
resource changes; do not archive an entire `.trk` as disposable runtime state.
No handler runs or automation is enabled. Repeat in a new directory after
quiescing or changing **any** input. `review` is not permission to cut over.

Each newly imported issue receives a fresh prefix-free ID. Identical legacy
IDs in different projects can map to different issues. `mappings.json`
indexes exact string keys by source token and entity kind, for example:
`jq --arg token "$TOKEN" '.[$token].issue["app-4kq"]' ~/trk-review/mappings.json`.
Never strip a prefix or infer a token from a folder name. Paths in historical
mentions are resolved relative to their original source; text stays unchanged.
`trk import lookup app-4kq --source "$TOKEN"` reads **recorded imports only**,
not proposed mappings. Omitting the token on an ambiguous lookup fails with
the candidates. Use the returned ID, not the old ID or `path:ID`, for all
ordinary commands. An unchanged previously imported source keeps its recorded
keys; changed, copied or relocated sources require reconciliation, not a second import.

##### Reviewing terminal legacy publication failures

In an offline window, leave the original journals and database untouched. Use
ordinary queue recovery with the old tools for current waits, not this review.
The review covers only three dispositions for historical verified-local waits:

- `pre_journal_stop`: a dirty-primary result and a lock-only directory, with a
  later independently acknowledged delivery.
- `superseded_failure`: a verified publishing journal stopped after a checkout
  change, with incident and repair notes and a later independent delivery.
- `abandoned_failure`: a verified publishing journal stopped by the pre-ref
  `read-tree` failure, with checkout inspection notes and explicit abandonment.

Start with the exact source token from an ordinary plan. Put a private JSON
file outside the trackers with `format: 1` and an `entries` array. Each entry
specifies `source`, full `wait_id`, `disposition`, `reviewer` and `reason`.
Include `later_wait_id` for either delivery case, and `effect_notes` (original
event sequence numbers) for publishing failures. In `reason`, record how you
confirmed the pinned broker's failure boundary and that no checkout effect or
ref update is unresolved. Notes alone do not qualify an attempt. If there is
any uncertainty, leave it blocked.

Run `import plan` with `--publication-review FILE` into a new directory. With
`evidence_sha256` absent, the plan stays `inspection_only`. Inspect each
`sources[].files.evidence[].terminal_review`: compare the exact source/repo,
wait, attempt, result and disposition, pin, directory and journal, Git state,
notes and any later receipt with the preserved originals. After independent
review, copy that entry's `evidence_sha256` into the review **file**, not
`plan.json`, and plan again in another new directory with the same option.
Only an exact match archives the attempt as a terminal failure. It neither
claims the old wait landed nor invents a receipt.

Keep the input file, original checkout, base reflog, pin bytes and operation
tree available through apply, verify and activate. They are rechecked at each
boundary. The build archives the review file, operation tree and source database
as evidence. Unexpected files, ownership, missing bindings or drift leave the
operation blocked; unrelated blockers still prevent import.

#### Human cutover runbook

**Human only.** Use a maintenance window and a fresh operator shell, never
an agent's environment. Stop on any failed command, wrong identity, unexplained
change or missing evidence. Never operate both trackers for the same work.
For self-hosting, **pause admissions before the final old-tool landing**:
otherwise a newly free slot may launch another issue with the old binary.
Leave the old queue available to complete that landing before draining it.

**Self-hosting:** project versions 28–29 can include the sealed `schema25_*`
history from the offline migration, with or without the paired watcher archive.
Check the archive counts in `sources[].inventory.counts` and the source-scoped
keys in `mappings.json`. Historical waits, results, watcher records and SQL
definitions are evidence only. Keep the sealed source backup as well as the
mapping ledger. Validation copies, missing seals and unknown layouts are not
eligible. On `unsupported_database`, keep using the original installation;
never strip objects, change version markers or clear ownership. Require a
fresh rehearsal and a new offline plan before switching.

**1. Pin the tools and rehearse away from production.** Record every source
root, database, settings location, Git primary, base and head, the destination
(including any existing work), launch environment, enabled workers, slots,
queries, destinations and queue options. Save the old `fields --type TYPE`,
`agent list` and representative `run ID --dry-run --full` JSON, including
the repository default from bare `fields`. Save `command -v trk`, `trk --version`
and binary hashes. Keep each old release with its package and skill. Stage the
reviewed new release in a separate bin directory or build the selected revision
with `cargo build --release --locked -p trk-cli` and preserve the resulting
standalone binary separately. For self-hosting confirm the build includes
the final landed revision. Don't replace the old executable or its skill link.

Use independent Git copies (no linked worktrees or shared Git directories),
consistent database backups, copied configuration and evidence, a disposable
`HOME` **and** absolute `TRK_HOME`, and a clean environment without live
selectors, launcher sockets or credentials. Check absolute paths, imports,
links and recorded Git identities before using copies. Never launch copied
profiles against real services. A copy taken during activity is **inspection
only**, even if its locks appear free. Never edit ownership to admit it.
Rehearse steps 3–6 with quiescent copies before the live switch. If the
sources are active, first drain them as in step 2, then take fresh copies.
A populated destination with bound checkout identities needs an isolated
environment preserving those identities or an independent populated fixture;
do not redirect its bindings.
Do not reuse a rehearsal plan, token or database for the real switch.

From the selected source tree the following disposable harnesses exercise
the switch without touching a production supervisor. They use local Git,
test agents and isolated queue and session processes, not authenticated
model or terminal services.

```sh
cargo test --locked -p trk-cli --test cli -- import_plan:: import_recovery:: \
  worker_waiting_until_landing scoped_worker_recovers_expired_attempt
cargo test --locked -p trk-cli --test repositories -- managed_research_uses_private \
  queue_lands_each_accepted gc_unassociated_scratch
```

**2. Freeze admissions, then drain.** Repeat with the matching old executable
and settings from **each** project root; do the equivalent for an existing
destination with its matching CLI. Suspend external scheduling, manual launches,
ticks and service auto-restarts. In these examples `old` and `new` are absolute
paths to the two executables, `repo` is a primary checkout and `archive` is a new
private directory outside all trackers and checkouts. Use distinct archive
names per participant. Adapt the old commands to the supported options of that
exact version. Check the reported database and human identity **before** stopping
anything. On a per-user destination, unscoped `worker stop --all` stops admissions
across the installation, including repository workers.

```sh
umask 077
cd "$repo"
"$old" whoami --json
"$old" worker list --json
"$old" queue status --json
```

If those are the intended participants, stop new admissions:

```sh
"$old" worker stop --all --json
"$old" worker list --json
"$old" sessions --json
"$old" list 'state=claimed' --json
"$old" list 'state=waiting' --json
"$old" queue schedule --json
```

Worker stop does not cancel occupied slots or stop gates. Let owners finish,
hand back unfinished work normally, and exit. Check `show ID --with runs,claims`
and the actual terminals, including waiting and recoverable sessions. Resolve
uncertain launches, deliveries, future gates, repairs and interrupted publication
with the original tools and receipts. A wake or replacement can create more
work. Recheck after the last landing: no active claims, occupied attempts,
live or recoverable sessions, executable waits, pending deliveries, operations
or GC. Only unowned manual waits may remain. Never infer quiescence from
an idle runner, elapsed lease or empty ready list.

```sh
"$old" queue stop --json
"$old" queue status --json
"$old" worker list --json
```

Require disabled intent, no runner or supervisor and no remote watcher.
Close observers, dashboards, integrations and all other clients. Confirm
no process can still write, including unattended services on other hosts.
If anything is uncertain, **stop the cutover**, not the evidence trail.

**3. Back up before setup or conversion.** With all participants offline,
take a consistent SQLite backup of each source and existing destination.
For example, in the old project shell after creating the private archive
directory, for an installation at `$repo/.trk`:

```sh
"$old" backup "$archive/api.sqlite" --json
sqlite3 -readonly "$archive/api.sqlite" 'PRAGMA integrity_check; PRAGMA foreign_key_check;'
tar -C "$repo" -czf "$archive/api.trk.tar.gz" .trk
shasum -a 256 "$old" "$new" "$archive/api.sqlite" "$archive/api.trk.tar.gz"
```

Require just `ok` and no foreign-key rows from SQLite. For a custom source
directory archive its actual path, not the example `.trk`. Save hashes,
absolute paths, Git refs and versions with the archives. Back up the entire
destination, old user configuration, external resources, session directories, worktrees and
Git metadata, journals, shared skill and links, service definitions and
compatible binaries separately. Verify a restore on copies. A main DB file
alone can omit WAL commits; a standalone SQLite backup never takes old
companions. Do not reopen sources after the final snapshot.

**4. Prepare the destination.** Use a clean human shell without legacy
selectors or agent identity. Set `export TRK_HOME="$HOME/.trk"` or the chosen
absolute destination. For an empty home only, follow the [legacy settings
review](#upgrading-existing-projects), then run `"$new" install --json` once.
For a compatible populated home inspect `"$new" upgrade --json` first.
Check `"$new" whoami --json` for the exact home, DB, human actor and shared
skill. Keep checkout verification, base and repository workers local.
Reconcile user-only settings, profiles and resources explicitly. Selecting a
checkout trusts its primary `.trk/config.toml` without a prompt, including
ignored files. Do not select an unconverted project as a new runtime overlay.

**5. Plan, build, verify and activate** as below. Keep other clients and
services off through step 6. A failed plan, build or verification leaves the
originals in place. Do not activate partial output. If activation began, use
[journaled recovery](#interrupted-activation-and-rollback); never restart both sides.

#### Building and activating an offline import

Use the same absolute `new` and `TRK_HOME` throughout. The example uses
two project roots and one old binary. Repeat `--legacy-binary` for each
compatible binary. The importer archives but never runs them, and archives
itself. Check disk space on all affected volumes.

```sh
review=$HOME/trk-cutover-review    # new, not an earlier inspection or rehearsal
plan=$review/plan.json
"$new" import plan "$repo" "$other_repo" --legacy-binary "$old" --output "$review" --json
```

Require `status: review`, no blockers, the exact destination and all expected
sources. Inspect `sources[].configuration.before` and `.after` against
**old binary** fields and previews captured before shutdown: both plan views
use the candidate's bundle. Check types, fields, defaults, launchers, compute,
landing, verification, workers and paths. Inspect file actions and unknown
resources. Compare mapping coverage, epic renames, actors and translated
edges. Reconcile differences explicitly. Any change requires a fresh review,
not editing JSON. An inspection plan or failed build must never be promoted.

The plan proposes removing the legacy `[issues] prefix` and installation-only
`user`, `claims`, `wait`, `queue`, `capacity`, `skill` and `run.worktrees`
settings from Git overlays. Review `configuration.installation_conflicts`
and `configuration.differences`; do not promote one project's settings to all
checkouts. The standard `research`, `plan`, `ops` and `trk_config` contracts
now permit no repository. `trk_config` asks for `requested_change` instead
of `requested_local_change`; don't rewrite saved answers. A differing
installation identity (`settings.user`) needs an explicit operator decision.

```sh
"$new" import apply "$plan" --json
"$new" import verify "$plan" --json
```

`apply` publishes `build/` only after completing a private candidate. It is
not a tracker home. `destination.sqlite` and `<token>.sqlite` are standalone
SQLite backups **before** forward migrations, including committed WAL data.
`files.json` maps absolute original paths to modes, symlink targets or SHA-256
keys under `blobs/`. This includes runtime evidence and configuration resources;
links are recorded, not followed as directory trees. Archive externally managed
worktrees, symlink targets and detached database resources separately. Keep the
review directory private, intact and at its original path. Copy it to safe
storage. Check staged `<token>.toml` against the corresponding original.
Handlers, profiles and prompts remain anchored at their declaring files.

`verify` rechecks the reviewed inputs, archived files, candidate integrity,
graph, history, mappings, authority, search and catalog previews. Inspect
`verified.json` and `build/report.json`. A changed input or artifact requires
a new review; don't patch a report or swap files. An interrupted build without
a completed `build/` may be retried with the unchanged plan. Nothing in a
`.building-*` directory is eligible for activation.

Reconcile totals per source and previous destination: issues by state,
epics including archives and memberships, all claims and runs, **all** events
in order (not just the latest notes), amendments, links, waits, deliveries
and receipts. Require one-to-one source keys, matching authorship, content,
graph and readiness, intact original evidence and no executable authority.
Retain `mappings.json`. Only after review and a successful verification:

```sh
"$new" import activate "$plan" --json
```

Activation re-verifies under exclusive maintenance, retires old databases and
companions **before** publishing the candidate and converts reviewed manifests
in place. Original files stay on their volumes under hidden `.NAME-before-…`
names. No Git commit or index change is made. Preserve these originals and
the completed journal; do not stage private files or commit the whole `.trk/`.

**6. Smoke-check before enabling writes.** Use the real source token and
legacy issue from this review. Set `NEW_ID` to the exact string in lookup's
`data.id` and `RUNNABLE_ID` to an eligible ready issue, if one exists. Repeat
the relevant checks for each repository, independent work and existing
destination work. Omit a preview if there is no such issue; don't create one.

```sh
"$new" whoami --json
"$new" repo list --json
"$new" list --json
"$new" list --repo "$repo" --json
"$new" list 'repo=none' --json
"$new" ready --repo "$repo" --json
"$new" epic list --all --json
"$new" import lookup "$OLD_ID" --source "$TOKEN" --json
"$new" show "$NEW_ID" --with all --mentions --json
"$new" log "$NEW_ID" --json
"$new" fields --json
"$new" agent check --json
"$new" whoami --repo "$repo" --json
"$new" fields --repo "$repo" --verbose --json
"$new" agent check --repo "$repo" --json
"$new" run "$RUNNABLE_ID" --dry-run --full --json
"$new" queue status --json
"$new" worker list --json
"$new" worker list --repo "$repo" --json
```

Compare search (`list 'text~term'`), notes, dependencies outside filters,
readiness, policy, workspace and landing with the review. Check that manual
waits remain unowned, historical receipts confer no authority, and no
automation is enabled. `--print` claims work; do not use it as a preview.
If a check fails, keep everyone offline and use [rollback](#interrupted-activation-and-rollback).

**7. Accept one writer and restart deliberately.** Record acceptance and
preserve the review, journals and archives. Review converted Git diffs; keep
required configuration in place, arrange reviewed commits for tracked changes
and ensure clean receiving checkouts. Retire old CLI entry points, checkout
skills shadowing shared guidance, old selectors and stale integrations. Update
scripts for exact mapped IDs and explicit `--repo PATH` on repository fields
and creation, including follow-ups. Omit it for independent work. Restore no
old supervisor, PID, lock or launch authority.

Use the selected release in **every** shell, launcher and service environment.
Start from a fresh human terminal with the intended endpoint, credentials,
absolute home and headless tools. An existing supervisor cannot pick up a new
PATH. Verify the resolved executable and checksum match `new` before starting.
Here `new` names the executable `trk`, and `worker` names a reviewed repository
worker; skip worker commands if you don't use workers:

```sh
export PATH="$(dirname "$new"):$PATH"
command -v trk
shasum -a 256 "$(command -v trk)" "$new"
trk --version
trk whoami --json
trk worker tick "$worker" --repo "$repo" --dry-run --json
```

Only if queue operation is intended, restore the reviewed options (including
`--no-gc` if appropriate). Starting it can execute gates across the installation:

```sh
trk queue start --json
trk queue status --json
```

Check for the expected live runner and supervisor, not just enabled intent.
Verify their process images against the selected executable. Confirm worker
scope, slot count, occupancy, query and first selection; for Rex use the
intended live session for first start.
Then enable **only** reviewed workers, one at a time:

```sh
trk worker start "$worker" --repo "$repo" --json
trk worker status "$worker" --repo "$repo" --json
trk sessions --json
```

Omit `--repo` for an installation worker; never substitute a global worker
for a missing local one. Observe the first admission and verified landing
before resuming other clients and external schedules. For later additions
plan only new sources against the populated home. An activated plan reports
`already_imported`, never a sync.

#### Interrupted activation and rollback

Keep services disabled. If work resumed after activation, first drain the
current installation normally and back it up, including any new work and
external resources. Stop all clients. Preserve `journal.json`, the review
directory and **all** hidden originals. Once maintenance starts,
`.import-maintenance.json` in the destination points to the exact plan and
ordinary commands refuse to proceed. **Never remove the marker or rename
SQLite companions by hand.** Use the original `new`, `TRK_HOME` and plan:

```sh
"$new" import rollback "$plan" --json   # human only; also retries interrupted restore
```

Require `status: rolled_back`. Before new writes this restores the previous
destination and source layouts, including WALs and converted manifests.
Check each with its matching binary
before resuming. Restore multiple cutovers newest first. If a path was
replaced or a configuration edited, preserve both versions and resolve the
reported conflict before retrying. Start any new attempt with a fresh plan.
Undo external setup separately: restore archived user configuration, shared
skill links, exact compatible executables, selectors and service environments.
Keep the rejected home and review isolated. Check old issue history, graph,
config and disabled supervision before deliberately restarting old services.

If rollback detects new writes on an intact, quiescent installation, it
refuses to overwrite work and reports `invalid_state`. The installation
stays frozen and `post-write.sqlite` in the review directory preserves the
active data. Keep it, `build/candidate.sqlite` and the originals. Compare the post-write
database with the candidate offline and reconcile the delta explicitly; do
not start a second writer, copy back a stale database or replay receipts.
If retaining the current installation is the decision, a human can run
`"$new" import keep "$plan" --json` to end the freeze **without restoring
anything**. This requires the unchanged frozen database and backup and
abandons automatic rollback for that cutover. Other refusals (busy clients,
damaged originals, an intervening import) do not imply a freeze or a backup.
If archives or journals are damaged, keep everything stopped and recover
into separate empty locations using the archived binaries, standalone SQLite backups and
`files.json` (restore modes and reviewed links, never stale process locks or
WAL files alongside standalone backups). Validate before choosing one writer.

### Server cutover

**Human only, outside a managed session.** Keep the old package, the verified
new archive (including this `install-upgrade.md`) and recovery storage available
offline. Rehearse first with disposable `HOME` and absolute `TRK_HOME`, independent
Git fixtures and isolated launcher endpoints. Copying a live home alone leaves
absolute checkout, session and automation paths pointing at real resources.

| Starting point | Safe route |
| --- | --- |
| Project release `v0.1.0` (SQLite 28), other project databases through 29 | Keep original binary and selectors. Use the [offline import runbook](#human-cutover-runbook), not `install` in that directory. |
| Pre-server per-user `928e9e0` or first dashboard `7ff7194` (SQLite 30, JSON 12) | Manual drain and offline `install` below. The attended source installer requires a compatible server lifecycle. |
| Per-user SQLite 30 with matching server lifecycle (e.g. `9f8145e057`) | [Attended source upgrade and interrupted upgrade recovery](#source--cargo-installation) for source installs; otherwise use the manual path. |
| Current per-user SQLite 31 | Review configuration and exact binary compatibility too. Use the manual path or [attended source upgrade](#source--cargo-installation), not both. |

1. **Drain with the original tools.** Follow [Stop and back up](#stop-and-back-up).
   Save queue options and each worker's enabled state, scope, slots and destination.
   Pause admissions **before** the last landing; leave the queue available to
   finish it. Resolve retained active/waiting sessions and uncertain gates with
   their original versions. Do not wake a session just to test compatibility.
   Stop the queue only after drain. Close clients, external integrations and
   foreground owners. The first dashboard runs until Ctrl-C; the pre-server
   build has no server command. For later builds use the matching `trk server stop`
   and check `trk server status --json` reports stopped. Stop any separate
   Tailscale owner too. No enabled intent, live owners or outstanding effects
   should remain on this manual path. Take and test the complete backup now.
2. **Review offline.** Set `new` to the absolute staged executable outside
   the original bin directory; `tracker` and `archive` come from the backup step.
   Do not switch `PATH` yet.

   ```sh
   export TRK_HOME="$tracker"
   "$new" --version
   "$new" upgrade --json > "$archive/review.json"
   ```

   Compare the build commit with `RELEASE.json`. Require the correct home,
   `read_only: true`, supported apply, available resources and either `current`
   or exactly **30 → 31** pending. A missing activity report on pending storage
   is not proof of drain. Review [configuration changes](#preview-and-optional-configuration-changes)
   separately. Resolve diagnostics first. Never patch storage versions or copy
   the database into a fresh install to get past a refusal.
3. **Activate once.** For an unchanged standard local configuration:

   ```sh
   "$new" install --json
   "$new" upgrade --json
   "$new" server status --json
   ```

   Use the original `--bundle github`, `--minimal` or `--from FILE.toml` when
   applicable. Require `db_created: false`, database `current` at 31, stopped
   listener, `automation.queue.enabled: false` and `workers_enabled: 0`.
   Check the automatic pre-migration copy under `backups/` for a 30 upgrade.
   On failure stop here: keep the error, binaries and both copies. With a
   compatible build inspect `upgrade --json`, `server status --json` and
   `server logs --json` without starting automation. Do not assume a failing
   install left storage unchanged. Resolve the cause before retrying.
4. **Check compatibility before enabling anything.** Switch CLI, editor,
   launcher and external MCP command paths together. Keep their original
   settings and restart clients; no built-in `trk mcp` or Node runtime is
   required. Check `command -v trk`, `trk --version` and shared skill status.
   Set `repo` to a trusted checkout and `id` to an existing representative issue.

   ```sh
   trk server start --json
   trk whoami --json
   trk fields --repo "$repo" --json
   trk agent check --repo "$repo" --json
   trk show "$id" --with runs,claims,notes --json
   trk queue status --json
   trk worker list --json
   trk dashboard --no-open
   ```

   Compare home, identity, graph, history, checkout bindings and retained
   attempts with the backup. Review [launch previews](#finish-the-upgrade).
   Require JSON 14, matching private protocol 4 and console 10. Pair a fresh
   tab with the separate code and compare that issue and both automation tabs.
   A stale refused socket can be reclaimed by `server start`; an incompatible,
   live, inaccessible or ambiguous endpoint requires the original owner.
   Never unlink sockets, clear locks, signal guessed PIDs or run old clients
   against the upgraded home. Close old tabs; credentials do not survive restart.
5. **Re-enable selectively.** Only if previously enabled and ready for merges,
   run `trk queue start` with the recorded options, then `trk queue status --json`.
   For each previously enabled worker, check `trk worker tick NAME --dry-run --json`
   and `trk worker destination NAME --json`, then `trk worker start NAME` and
   `trk worker status NAME --json`. Include `--repo PATH` for repository workers.
   Verify occupancy and the next landing before reopening general admissions.
   Leave disabled services off. `server stop` preserves intent; even `show`
   can restart enabled work. Do not reinstate legacy watchers alongside the server.

**Abort or rollback:** before activation retain the original installation.
After activation drain again with the compatible version. If writes or
publication may have occurred, preserve the entire newer state and reconcile
forward; a database restore cannot undo a Git publication. Only with no
unreconciled changes use [full offline restore](#recovery--rollback).
For imports use [guarded rollback](#interrupted-activation-and-rollback) instead.

### Upgrading the per-user installation

These steps apply only to a **compatible per-user home**. They do not
combine trackers or translate project IDs. Use the [human runbook](#human-cutover-runbook)
for project databases. The [storage baseline](#supported-sqlite-baseline)
and schema-2 configuration must both be supported.

For a current-schema installation with compatible server commands, use the
[attended source installer](#source--cargo-installation) **instead of** the manual shutdown and replacement sequence. It
keeps persisted automation settings intact. Finish work and preserve external
resources first; the manual steps below are for other channels and recovery.

#### Stop and back up

1. In a human shell, use the **old binary** to confirm the installation
   (`trk whoami --json`), record its absolute home, executable, version, queue
   options, workers and launcher settings. Save representative `fields`,
   `agent check` and issue dry-run output for comparison, including each trusted
   `--repo PATH` context. Subcommands for existing issues use the ID alone.
2. Suspend scheduled starts and stop new admissions (`trk worker stop --all`).
   Inspect `trk worker list`, `trk sessions` and `trk queue schedule`. Finish
   active sessions and preserve uncommitted work and handoffs. Resolve uncertain
   launches, deliveries and publication before proceeding. Stop any legacy trk
   MCP servers. Replacing a binary does not replace running processes.
3. Run `trk queue stop`, then `trk queue status --json`. Wait until no runner,
   supervisor or condition is active. Stop remote watchers on their hosts and
   any manual one-shot runs too; disabled intent alone is not proof that all
   writers have stopped. Close dashboard observers and other clients. Older
   versions without `queue stop` require stopping foreground watchers manually.
   Stop the local server last with its original binary (`trk server stop`,
   then `trk server status --json`, or Ctrl-C for the first dashboard).
   Do not run ordinary reads in the offline window.
4. Back up the **entire home** and matching executable or release package.
   Use a new private directory outside the tracker. For example, after shutdown,
   with the old `trk` on `PATH` and `tracker` set to the verified absolute home:

   ```sh
   set -eu
   umask 077
   : "${tracker:?Set tracker to the absolute home from whoami}"
   archive=$(mktemp -d "$HOME/trk-before-upgrade.XXXXXXXX")
   backup="$archive/home.tar.gz"
   trk --version > "$archive/version"
   cp -p "$(command -v trk)" "$archive/trk"
   trk backup "$archive/tracker.sqlite" --json
   tar -C "$(dirname "$tracker")" -czf "$backup" "$(basename "$tracker")"
   tar -tzf "$backup"
   shasum -a 256 "$archive/trk" "$archive/tracker.sqlite" "$backup"
   ```

   Record the paths and hashes. Keep the original release package and shared
   skill links as well as the executable. Include `home-version`, configuration,
   agents, types, prompts, sessions, worktrees, logs and all SQLite companions;
   `trk backup` alone is database-only. Separately preserve checkout manifests,
   imported resources, Git metadata, external worktrees and uncommitted work,
   custom skill files, service configuration and optional Herdr settings.
   Verify a restore on isolated copies. Keep clients stopped.
5. Stage the reviewed binary separately from the old executable and package.
   Use a new release `--bin-dir`, or build the reviewed source with
   `cargo build --release --locked -p trk-cli` and keep the resulting `trk`
   in a separate directory. This is the manual alternative to the attended
   source installer; do not combine the two procedures.
   In the following commands use that exact new `trk`; verify `command -v trk`,
   `trk --version` and the build commit. Keep the same absolute `TRK_HOME`.

#### Preview and optional configuration changes

Inspect the installation **before opening it with ordinary commands**:

```sh
trk upgrade                         # read-only preview
trk upgrade --json                  # the same report in the JSON envelope
trk upgrade --bundle local          # explicit source for unknown provenance
trk upgrade --from /path/to/bundle.toml
trk upgrade --minimal
trk upgrade --bundle github --candidate /path/to/proposed.toml --json > review.json
```

Without an override, preview uses `~/.trk/install-source.json`. Unknown or unavailable
sources produce an incomplete-resource report and require explicit selection; they
never fall back to standard. Overrides affect this preview only, not provenance.
Source options are mutually exclusive.

The report separates SQLite readiness and automatic-backup implications from
configuration and resource review. Sources must be built-in bundles, explicit
manifests or minimal; directory seed copying is not supported. Minimal mode does
not seed standard resources. Ordinary installation preserves supported
configuration, identity, data and custom resources. Unversioned or unsupported
configuration is refused without writes; install cannot reseed it.

When skipping releases, review the intervening release notes and the current
preview. Only starting points inside the supported database and configuration
floors qualify for upgrade. A database migration alone does not validate launcher
compatibility, preserved custom profiles or authority contracts. See the
[development compatibility checks](development.md#upgrade-recovery-and-uninstall-trial).

Preserved configuration can still require explicit repair after a bundle or
grammar change. A removed export, field expectation or prompt input is not kept
alive by `@1`; trk must diagnose an unusable reference rather than select a
different role, workflow, landing or bundle version. Update the declaring
manifest, affected routes/defaults/bindings and custom templates deliberately,
then inspect required fields, agent checks/previews and issue dry-run plans
before launching. See
[reference/configuration migration](config-schema-2.md#upgrading-bundle-references-and-configuration).
Saved issues, original named answers and their filing-time order,
legacy descriptions, history and custom resource files remain preserved; no
automatic answer conversion or invented evidence repairs a changed contract.

Preview inspects a locked private copy of the database and WAL/journal. It does not
use migrate-on-open, create/prune backups, refresh skills or change tracker
files. Unsupported configuration remains unsupported. JSON includes
`database`, `install_source`, `selected_source`, `resources`, `semantic_migration`,
`apply`, and `warnings`; an incomplete source comparison is reported separately
from database readiness.
For current storage, `activity` reports claimed issues, sessions, outstanding
worker attempts and queue ownership/lock indicators from the private snapshot.
It is null for other storage states. For admitted current **and pending** storage,
`offline_blockers` lists durable ownership, unfinished effects and inconsistent
claim state independently of the scheduler; it is null on admission failure.
Enabled automation alone is not activity. This is a point-in-time check, not a lock.
An available-source report supplies an install command as an argument array, not
an instruction to execute automatically. Review configuration errors before applying.
The preview neither stops writers nor replaces the [full backup](#stop-and-back-up).

The same preview includes a **schema-2 migration artifact** for reviewing a
current-version configuration change, not importing a legacy grammar. Review
candidate TOML, effective defaults, required text fields and proposed plans,
including instructions, templates, harnesses, tools, workspace, deliverable and
landing. The two filing defaults are reported separately. The representative
issue for each type uses its saved checkout and current overlay, never the
invoking directory. Missing or invalid checkout context makes that plan unavailable.
Types with no saved example use an independent sample, or `/<sample-checkout>`
for Git-only work. These are not live launch checks. Review other associations
and compare the old binary's saved plans too. Unresolved references and possible authority broadening require
explicit review. Imported templates resolve through their declaring manifests.

New schema-2 issues use repeated `--field name=text` answers, discoverable with
`trk fields` or `trk fields --repo PATH` for a checkout. Default selection
has the same requirements as explicit selection.
Configuration review does not convert issue content or invent named answers.
Historical issues need not satisfy new filing fields merely to be read or worked.

`semantic_migration.artifact_version` remains `1`. `apply.supported` reports
database admission, **not** approval or a guarantee of semantic apply. Config,
graph and template source identities, database snapshot, candidate input and
binary identities bind the report to its inputs.

For custom mappings or edits, supply `--candidate FILE`: a **complete proposed TOML
configuration**, not a patch. It is rendered with `~/.trk/config.toml` as its anchor,
not the candidate file's directory. Preview the candidate, edit it if necessary,
then **rerun preview after every edit before approving**. Candidate diagnostics or
unavailable proposed per-type plans prevent apply.
Source flags control comparison, not which composition the candidate activates.
Without `--candidate`, the proposed TOML is the existing config. `--minimal`
does not implicitly activate standard; unknown provenance requires an explicit
source for apply. Change imports and `use` in the candidate if switching.

For an **optional configuration change**, save the **whole JSON envelope**
in a private file outside the home. Review every displayed type, workflow
and authority change before applying that exact report:

```sh
trk upgrade --bundle local --candidate /path/to/proposed.toml --json > review.json
# Read review.json and copy data.semantic_migration.identities.artifact_sha256.
trk upgrade --apply review.json --accept SHA256
```

Replace `SHA256` with the exact artifact hash. `--accept` explicitly approves
**all displayed type, workflow and authority changes**, not merely the TOML bytes.
Custom files remain untouched. Reviewing a schema-2 configuration change does
not authorize cleanup of retained resources or change fallback lookup rules.

Apply infers the selected source and candidate path from the saved artifact;
source flags (`--bundle`, `--from`, `--minimal`) and `--candidate` cannot accompany `--apply`.
It refuses missing or incorrect acceptance, tampered reports and stale inputs.
If any reviewed input changes, generate and review a fresh preview rather than
reusing the old approval hash.

Semantic apply writes only `~/.trk/config.toml`, atomically and with synced backup
and recovery journal under `~/.trk/migrations/<artifact-sha256>/`. It does not migrate
the database or rewrite issues, history, existing session plans, resource files or
install-source metadata. This directory is not a replacement for a full backup.
Retry the same apply command after interruption: before the config rename,
recovery rechecks freshness; after the rename, retry succeeds if the config still
matches the candidate. Reapplying the same artifact also succeeds while that
candidate remains installed. Do not overwrite subsequent config edits to force
recovery; preview and review the current state instead.

#### Finish the upgrade

Put the reviewed release in its intended location, using the same channel
as before. Confirm `command -v trk` and `trk --version`. If you moved or
rebuilt the executable, generate a fresh preview; never reuse stale approval.

**Before reinstalling or running ordinary commands**, ensure the tracker
configuration explicitly uses `schema = 2` and its current keys.
There is no unsupported-grammar importer: retain the old binary
and backups while deliberately rewriting unsupported configuration and reviewing
its effective routes, resources and authority. `--minimal` does not bypass this
requirement, and database migration does not convert configuration.

Run `trk install` once to refresh shared guidance. It preserves existing
configuration, custom data and resources. It does not switch compositions,
import databases or modify Herdr. Check `trk whoami --json`, `trk fields --json` and
`trk agent check --json`, then repeat with `--repo PATH` for each trusted
checkout. Compare with the saved outputs, including defaults and launcher order.

Before restarting automation, check a mixed-launcher installation deliberately:

- Compare `launcher.use` and profile definitions with the backup.
  Keep named Rex, tmux, hc, Herdr and custom profiles used by retained attempts;
  selecting a new default must not replace or rename them.
- Inspect `trk show ID --with runs,claims --json`, `trk runs ID --json`
  and `trk log ID --json` for representative active, waiting, ended and
  replacement attempts. Historical pi-host runs remain readable; preserve
  their archived inbox records. Inspection does not restore those sessions
  or permit terminal delivery to them.
- Verify the original launcher name, recorded address, host and available run
  evidence before probing or delivering. Today's launcher order, a terminal label
  or installation source is not proof of an old attempt's launcher. Missing
  profiles and unknown liveness require inspection and restoration of the verified
  original profile, not fallback, automatic reap or a duplicate launch.
- Preview future plans with `trk run ID --dry-run --full --json`, then check each selected
  launcher's documented capabilities before real execution. Rex paste delivery
  does not provide inbox acknowledgement/completion or harness-conversation restore
  parity. Preserve work and reconcile uncertain resources before a human chooses
  the normal reopen/relaunch path. Do not reseed, force migration or delete
  unrelated settings/resources to make a compatibility check pass.

Check an existing issue with `trk show ID` and review configuration drift.
Restart harness sessions with the new CLI only after checking the shared
skill and retained profiles. The human can restart the queue with
`trk queue start` when ready for conditions to run, and separately preview
and enable the intended workers. Neither action implies the other.

#### Supported SQLite baseline

Configuration grammar **2**, SQLite schema versions, the JSON envelope version
and bundle API versions are independent. The per-user storage format starts
at SQLite **30**. This build uses **31**. Use `upgrade` to preview and
`install` offline to migrate a compatible 30 home. Newer databases return `newer_database`.

**Do not replace an existing project binary with this build.** Project databases
through 29 require an explicit offline import into a separate installation.
`install`, ordinary commands and observers refuse them. An upgrade preview
does not offer an in-place migration. Preserve the original binary, complete
tracker directory and backups. Never edit SQLite header values to bypass admission.

### Historical project upgrades only

**Historical reference begins here.** This section and the schema-25
procedure below describe compatible **project binaries only**, not the
per-user CLI or a shortcut to SQLite 31. Use the [human cutover runbook](#human-cutover-runbook)
to import eligible project databases. The old selectors, local paths and
operator examples below apply only to those historical versions.

The project 26 → 27 migration removes `issue.waiting_check`, `issue.last_check_exit` and
`legacy_wait_result`. It refuses a database containing any populated legacy check
or exit value, any legacy result row, or an accepted wait with a `legacy_shell` or
`legacy_record` definition. Pending named gates also block migration: their old
policy fingerprints cannot authorize execution under the current policy model.
Finish those gates with the compatible old binary before upgrading. Completed
gate evidence remains unchanged. Migration does not discard retained wait state
or invent replacement evidence. Live ownership and queue activity also block
migration. Finish sessions and stop the queue, writers and observers before retrying.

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

Configuration must already use grammar 2; adopting it is a deliberate prerequisite,
not an upgrade side effect. Review the active catalog, required filing fields,
routes, compute and landing; see [schema 2](config-schema-2.md). Keep backups and
account for old resources and their consumers. Installation does not rename issue
types, satisfy old review obligations or remove blocker relationships. Reseeding
does not convert authored issues or custom definitions.

In the historical self-hosting setup this repository's `.trk/` was existing,
untracked project state; it was not part of a source upgrade.
`trk --version` prints the package version and build commit, for example
`trk 0.1.0 (<commit>)`; see [release steps](development.md#releasing-trk).
Running agent sessions keep the binary they started with.

#### Schema 25 copy migration and operator cutover

This procedure produces **project schema 28**, not a per-user installation.
Use only with the matching historical project tools.

The supported tool is `scripts/migrate_schema25.py` from this source checkout.
It requires Python 3.12+ with its standard-library SQLite module (FTS5 and JSON),
not a Python package installation. Keep the complete source checkout; the tool
uses its historical schema fixture and migration SQL. It accepts exactly one mode:

```sh
python3 scripts/migrate_schema25.py SOURCE_DB OUTPUT_DIR --validation-copy
python3 scripts/migrate_schema25.py SOURCE_DB OUTPUT_DIR --offline
```

These are alternatives. `OUTPUT_DIR` **must not exist**; retries require a fresh
path, never overwriting earlier evidence. The tool leaves the source unchanged,
uses SQLite backup to create `OUTPUT_DIR/backup-v25.db`, and migrates a separate
`OUTPUT_DIR/trk.db` transactionally to schema 28. Both database files are closed
in DELETE journal mode. It writes `report.json` last, only after success, with
backup and migrated database SHA-256 hashes. A failed or interrupted output is
not a candidate, even if its database already reports schema 28: preserve it for
diagnosis and rerun from the source into a new directory. There is no resume or
promotion flag. The source remains usable with the compatibility CLI. The tool
validates the schema-25 structure, integrity and foreign keys; review its counts
and blockers rather than changing SQL to make
admission succeed. It never executes wait payloads, rewrites configuration or
resources, or activates its output.

| Mode | Admitted state | Use |
| --- | --- | --- |
| `--validation-copy` | Active ownership and supported pending named gates remain intact. | Sealed inspection only: `report.json` says `mode: validation`, and triggers block operational table writes. |
| `--offline` | No active claims/runs, recoverable sessions, worker/queue activity or pending executable waits. Unowned manual waits may remain. | Production candidate, **only after** the operator has independently stopped all writers. |

Both modes refuse a currently pending unsupported legacy wait, including a waiting
issue whose latest accepted wait has a legacy kind or whose `waiting_check` is
non-null. Resolve it through the compatible CLI; migration must not reinterpret
it as a named gate. A validation copy preserves ownership, not permission to
resume it. **Never activate or promote a validation output, remove its sealing
triggers, clear ownership in SQL, or change its report to claim it is offline.**
Create a fresh offline candidate from the source after normal lifecycle completion.

##### 1. Preserve the compatibility path and inspect a validation copy

Choose absolute paths; keep all outputs and archives outside the tracker:

```sh
project=/absolute/path/to/project
tracker="$project/.trk"                    # use the actual custom directory if any
checkout=/absolute/path/to/reviewed/trk-source
old_cli="$tracker/bin/trk"                 # or the exact compatible binary's path
installed_cli="${CARGO_HOME:-$HOME/.cargo}/bin/trk"
work=/safe/path/trk-schema25-cutover       # a fresh, operator-chosen directory
mkdir "$work"
cp -p "$old_cli" "$work/trk-before-cutover"
"$old_cli" --version > "$work/trk-before-cutover.version"
"$installed_cli" --version > "$work/trk-installed.version"
validation="$work/validation"
python3 "$checkout/scripts/migrate_schema25.py" \
  "$tracker/trk.db" "$validation" --validation-copy
cat "$validation/report.json"
```

For that historical installation, the compatibility CLI was
`/Users/rodrigosetti/Code/trk/.trk/bin/trk`; the installed global dashboard binary
was `/Users/rodrigosetti/.cargo/bin/trk`, build **ddcb784124**. Those paths are
not current installation instructions. Use the matching historical global
binary's explicit absolute path for dashboard verification, not `trk` resolved
through `PATH` and not the compatibility binary. Record the actual installed version;
a build mismatch requires review before proceeding.

Until cutover, **all source issue lifecycle commands use the compatibility
CLI**. In managed sessions retain inherited `TRK_DIR`, `TRK_ACTOR` and `TRK_RUN_ID`
unchanged; do not point that environment at a copy or substitute a human actor.
Use explicit `--dir` only for isolated read-only inspection:

```sh
# Copy configuration for inspection; do not run install or reseed the copy.
cp -p "$tracker/config.toml" "$validation/config.toml"
"$installed_cli" --dir "$validation" dash --json > "$work/validation-dashboard.json"
sqlite3 -readonly "$validation/trk.db" \
  'PRAGMA user_version; PRAGMA integrity_check; PRAGMA foreign_key_check;'
```

If configuration imports relative resources, mirror them at the same relative
paths for inspection, including resources outside the tracker when referenced.
Do not rewrite source configuration or replace custom resources to make a copy
load. Review the dashboard JSON for the expected issues and compare counts and
history to the report and `backup-v25.db`. Expect SQLite version `28`, integrity
`ok`, and no foreign-key error rows. Do not start workers, a queue, sessions or
interactive dashboard actions on the validation copy. Successful inspection is
not proof that production is quiescent.

##### 2. Finish the old lifecycle and take the full offline archive

This step belongs to the human operator and the existing sessions, **not an
agent impersonating a human**. With the compatibility CLI:

- Disable new worker admissions with `worker stop NAME...`, then inspect
  `worker list --json` and each `worker status NAME --json`. Stopping workers does
  not finish their sessions or release their ownership.
- Finish **this migration session and every other active/recoverable session**,
  retaining work and handoffs. Inspect `sessions --json`,
  `show ID --with runs,claims --json` and waiting issues. Complete or explicitly
  resolve every pending executable wait, including this work's landing gate,
  through the old lifecycle. Waiting on a gate is not completion.
- As the human, run `queue stop`, then inspect `queue status --json`. Confirm no
  runner, supervisor, retry or condition remains active. Stop remote workers and
  watchers on their hosts, manual one-shot runners, old MCP servers, and every
  other process that can reopen or write the tracker. Close dashboard observers
  too. Disabled intent or a quiet local process list alone is insufficient.

Do not clear claims, runs, worker reservations, queue rows or wait fields with
SQL, even in a snapshot. Resolve uncertain ownership through the compatibility
CLI and verified original launcher. An offline refusal is a reason to stop and
resolve the reported state, not permission to bypass it.

Once no processes use the tracker, take the full archive and inspect it:

```sh
archive="$work/tracker-before-cutover.tar.gz"
tar -C "$(dirname "$tracker")" -czf "$archive" "$(basename "$tracker")"
tar -tzf "$archive"
```

Include the complete directory: database and any WAL/SHM/journal companions,
configuration, custom resources, binaries, sessions, worktrees and logs. Preserve
source work outside it and any shared settings separately as described above.
Keep the retained old binary and its version alongside this archive. Keep all
writers and observers stopped from this archive through cutover; database checks
cannot prove that a remote or manual process will not start writing again.

##### 3. Create and review a fresh offline candidate

```sh
candidate="$work/production"
python3 "$checkout/scripts/migrate_schema25.py" \
  "$tracker/trk.db" "$candidate" --offline
cat "$candidate/report.json"
cp -p "$tracker/config.toml" "$candidate/config.toml"
# Mirror any relative resources as for validation, without changing the source.
"$installed_cli" --dir "$candidate" dash --json > "$work/production-dashboard.json"
sqlite3 -readonly "$candidate/trk.db" \
  'PRAGMA user_version; PRAGMA integrity_check; PRAGMA foreign_key_check;'
```

Require a successful offline report, the expected issue/history counts, and the
same integrity checks as above. Inspect with the installed global binary and
close all candidate observers afterward. The tool's database backup does **not**
replace the full tracker archive. If the source changed after the archive or
candidate snapshot, stop: finish its lifecycle, archive again, and generate a new
candidate in a fresh directory.

Only the human operator, after confirming no writers and a usable full archive,
may swap the database. The following stages a standalone SQLite backup of the
candidate, then preserves the old database and all present companions together:

```sh
set -eu
staged="$tracker/trk.db.schema28-next"
test ! -e "$staged"
sqlite3 -readonly "$candidate/trk.db" ".backup '$staged'"
old_db="$work/pre-cutover-db"
mkdir "$old_db"
for name in trk.db trk.db-wal trk.db-shm trk.db-journal; do
  if test -e "$tracker/$name"; then
    mv "$tracker/$name" "$old_db/$name"
  fi
done
mv "$staged" "$tracker/trk.db"
"$installed_cli" --dir "$tracker" dash --json > "$work/cutover-dashboard.json"
```

Run these commands from outside the tracker and its worktrees. Do not let a
process reopen the tracker between moves. If interrupted, keep processes stopped
and restore the old database **with its matching companions**, or use the full
restore below; never mix old sidecars with the migrated database. Only `trk.db`
is replaced: the source config, resources, provenance and session/worktree files
remain unchanged. Select the reviewed installed binary explicitly for subsequent
commands and new sessions. Restart workers/queue only after reviewing the
dashboard, configuration compatibility and future execution plans. These are
operator instructions, not a claim that this project's live tracker was migrated.

##### Retained wait history

The migration preserves original SQLite values, including snapshot text without
JSON reserialization, in update/delete-protected history tables:

- `schema25_accepted_wait`: every original accepted wait, with its original
  issue, revision, claim and snapshot.
- `schema25_legacy_wait_result`: every legacy result, referencing the archived wait.
- `schema25_gate_result`: every original gate result, referencing the archived wait.
- `schema25_issue_wait`: original `id` (referencing the issue), `waiting_check`
  and `last_check_exit` values.

Supported accepted waits and their gate results remain operational as well.
Unsupported accepted waits and their gate results exist only as inert history;
the removed legacy issue columns and result table remain inspectable through
the archives. Unrelated issue data, events, attribution and ownership are not
rewritten. These archives are evidence, not commands or authority to execute.
For example, substitute an actual issue ID below:

```sh
sqlite3 -readonly "$candidate/trk.db" <<'SQL'
.headers on
.mode quote
SELECT * FROM schema25_issue_wait WHERE id = 'PROJECT-ID';
SELECT * FROM schema25_accepted_wait
 WHERE issue_id = 'PROJECT-ID' ORDER BY revision;
SELECT r.* FROM schema25_legacy_wait_result AS r
 JOIN schema25_accepted_wait AS w USING (wait_id)
 WHERE w.issue_id = 'PROJECT-ID';
SELECT r.* FROM schema25_gate_result AS r
 JOIN schema25_accepted_wait AS w USING (wait_id)
 WHERE w.issue_id = 'PROJECT-ID' ORDER BY r.finished_at;
SQL
```

##### Restore after a schema-25 cutover

Stop all sessions, workers, queue processes, remote/manual runners and observers
before restoring. Preserve the entire current tracker at an unused path; never
overlay it. Extract the full archive at the exact original directory and restore
the saved compatibility binary to its original executable path:

```sh
set -eu
preserved="$work/tracker-after-cutover"
test ! -e "$preserved"
mv "$tracker" "$preserved"
tar -C "$(dirname "$tracker")" -xzf "$archive"
cp -p "$work/trk-before-cutover" "$old_cli"
"$old_cli" --version
```

Use the old executable, not the global schema-28 binary, to inspect the restored
tracker before restarting compatible sessions. Restore separately archived shared
settings if changed. The exact directory location matters for recorded worktree
and session paths; the archive restores the matching database/sidecars together.
If any post-cutover writes occurred, do **not** destructively replace them with
the old archive: retain both states and reconcile those changes, or fix forward
with a compatible binary, before authorizing rollback. A database-only backup
does not restore configuration, resources or session files.

**End of historical project procedures.** The remaining sections refer to the
per-user CLI and the selected `TRK_HOME` (default `~/.trk`).

### Migrating agent sessions to the shared CLI skill

trk no longer ships an MCP server, tool executor or issue-scoped tool allowlist.
Managed and unmanaged agents use the same installed skill and CLI. The assigned
issue is a responsibility, not a permissions boundary; use ordinary commands for
other issues, follow-ups and blockers while keeping agent attribution.

Finish active sessions, preserve uncommitted work and handoff notes, and back up
tracker configuration before updating. `trk install` sets up the shared skill
but preserves existing config and prompt overrides.

#### Refreshing stale generated guidance

The release package includes `SKILL.md` and all references. On `trk install`,
the default `~/.agents/skills/trk` (or your configured `[skill] path`, relative to `HOME`)
links to the package's stable `.trk-package/skill` path beside the executable. Upgrading
the release package in the same `--bin-dir` updates what unmanaged and managed
readers see through that link immediately, without a tracker command. This only
updates guidance; schema and configuration upgrade steps still apply.

After backup and upgrade review, run `trk install` once to migrate a legacy
embedded copy. It replaces a real directory only if its **entire** file tree
matches a known shipped copy. Modified, incomplete and unknown trees, extra
files or directories, and custom symlinks (including harness aliases) are left
alone. Review and move a custom path aside yourself, or choose a new `[skill] path`
and update aliases if you want to adopt the package. An empty `[skill] path`
disables skill setup. Managed launch does not copy guidance into the working
directory. Check for stale checkout-local copies that might shadow the shared skill.

`trk whoami --json` and install reports distinguish matching `package` links
and `current` embedded copies from known `outdated` copies, `custom` paths,
other `linked` paths, `package-outdated`, `package-missing`, `missing`, and
`disabled`. Comparisons are against the **invoked binary**, not checkout source.
Check `command -v trk` and `trk --version`. If a package link is missing or
mismatched, reinstall the intended matching package in its original bin dir.

To keep an installation version-matched while your default trk upgrades, install its
explicit release into a **separate** `--bin-dir` and put that directory first
on `PATH` for setup and for both managed and unmanaged sessions. A new skill
path links to that pinned package, not the default package. If an existing link
points elsewhere, move it aside explicitly or choose a new configured path; trk
never repoints custom links. A standalone binary uses an embedded copy
instead. Do not copy a newer skill onto an older binary.

Review stale custom instructions as well as the generated copy:

- Remove project selection from scripts and prompts. Preserve managed
  `TRK_HOME`, actor, run and authority generation. Never derive the tracker
  from Git or the issue ID. Pass `--repo PATH` deliberately when discovering
  repository fields and creating associated work. Replace old issue arguments
  with exact strings from `trk import lookup`; keep historical text intact.
- Replace obsolete `wait --condition` / `-c` shell checks with an eligible named
  gate discovered through `trk gates --issue ID --json` and its input definitions,
  or a manual `trk wait ID --reason "decision needed" --json` for a human
  decision. There is no arbitrary shell-condition replacement flag. Preserve
  historical wait evidence and follow upgrade refusals; never rewrite it to pass.
- Replace `install --preset NAME` and `--list-presets` with `--bundle NAME` and
  `--list-bundles`; retired flags are not aliases.
- Replace `install --from DIR` with an explicit reviewed TOML manifest exporting
  `compositions.local`, passed as `--from FILE.toml`. Directory copying and implicit
  manifest discovery are unsupported; retain custom resources and declare them
  explicitly rather than assuming a directory import converts them.

Then inspect `trk agent check --json`, `trk agent check --repo PATH --json`,
agent previews and issue dry-runs before restarting automation. Refreshing
guidance does not restore a claim, change authority or satisfy a landing gate.

#### Reviewing retained custom instructions

There is no copied-resource compatibility runtime or automatic rewriting of old
prompts and profiles. Review retained custom resources explicitly and declare
their replacements in schema-2 configuration or imported manifests. Preserve
models, custom settings and unrelated MCP servers while making those changes.

Custom read-only/sandbox policies are preserved, not relaxed automatically.
Selecting an incompatible profile fails with guidance to allow shell execution
and writes to the selected `TRK_HOME`. Review customized profiles and prompts using
the steps below; an upgrade is not permission to delete unrelated MCP settings.
Managed agents keep inherited identity. Unmanaged agents must establish a stable
`agent:<harness>:<session-id>` using `TRK_ACTOR` or `--as`, rather than accepting the
configured human default; verify it with `trk whoami --json`.

1. Compare user harness profiles with the current
   [bundle config seed](https://github.com/rodrigosetti/trk/blob/main/seed/bundle-config.toml)
   and [standard bundle](https://github.com/rodrigosetti/trk/tree/main/bundles/standard).
   Remove trk-only `trk mcp` registrations, tool-name allowlists, `trk_args` and
   `trk_tools` template references, `server_instructions`, and any overlay hiding
   the trk skill (`skills.ignoredSkills: [trk]`). Remove legacy agent `[trk_tools]`
   tables. Shipped read-only/none levels are removed: unset old selections or define
   custom levels permitting shell execution and writes to the selected `TRK_HOME`,
   even outside the worktree. Keep actor/run environment and instruction delivery.
2. Update user prompt overrides (including included `_rules` templates).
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
   --json`, and `trk run ID --dry-run --full --json`. Check instruction/briefing delivery,
   shared skill discovery from checkouts and issue worktrees, CLI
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

For a project import use [journaled rollback](#interrupted-activation-and-rollback)
instead. The following covers ordinary upgrades of one installation.

Prefer fixing forward with a compatible binary when tracker data must retain
post-upgrade changes. `newer_database` means the executable is too old, not that
the database needs resetting. Never edit `PRAGMA user_version` to force a downgrade.
An unsupported older database likewise requires a compatible binary, not a reset.
Recovery is an explicit operator action; trk never restores a snapshot, deletes
legacy state or destructively rebuilds the tracker automatically.

To return to a pre-upgrade state, use the **matching old binary and stopped
home backup together**. A routine `./install.sh` archive additionally needs
the original worktrees (see step 2). If any writes occurred after the backup,
stop clients, preserve a fresh backup and reconcile the changes before switching.
Never overwrite new work with the earlier archive.

1. Stop admissions, finish sessions and stop all workers, queue, MCP and
   dashboard processes [as above](#stop-and-back-up), using the compatible
   current binary. Do not restore over live SQLite connections.
2. Verify the archive and matching executable against the recorded checksums
   (for `./install.sh`, run `shasum -a 256 -c SHA256SUMS` in the recovery
   directory). Keep the upgraded directory intact and extract the pre-upgrade
   archive at the **original tracker path**:

   ```sh
   set -eu
   : "${tracker:?Set tracker to the original absolute home}"
   : "${backup:?Set backup to the verified home archive}"
   test -d "$tracker" && test ! -L "$tracker" || exit 1
   test ! -e "$tracker.after-upgrade"
   test ! -L "$tracker.after-upgrade"
   mv "$tracker" "$tracker.after-upgrade"
   tar -C "$(dirname "$tracker")" -xzf "$backup"
   ```

   Choose an unused preservation path. Do not overlay the backup onto the migrated
   directory or leave migrated WAL/SHM files beside a restored database.
   Session/worktree paths can be absolute; this is recovery in place, not relocation.

   **Only for a source installer archive that omits top-level `worktrees`:**
   before reopening the tracker, move `"$tracker.after-upgrade/worktrees"` back
   to `"$tracker/worktrees"` if the preserved entry exists (including a symlink).
   First verify that the destination does not exist, even as a dangling symlink.
   Move the existing tree intact; do not recreate checkouts, reset them or
   discard dirty files. If needed worktrees are missing, recover them separately
   from a full backup before resuming work. For a full archive that includes
   worktrees, leave the preserved directory intact; do not merge the two trees.
3. Restore separately backed-up configuration, shared guidance, links and
   Herdr resources if changed. Restore the retained release package to the
   same bin directory (or the matching standalone executable). Confirm the
   version, then use that executable with the original `TRK_HOME` to inspect
   `trk whoami --json`, `trk show ID` and the restored configuration.
   Keep incompatible binaries away from the restored home.
4. Restart
   only compatible harness sessions (and legacy MCP servers if required by the
   old binary). Review old claims, waiting conditions, worktrees and worker
   destinations before the human restarts the queue or worker admissions.

If only a standalone `trk backup` or migration snapshot is available, it can
recover database contents, **not configuration, installation markers or
session files**. Preserve the current directory and stop all processes.
Recover into an isolated copy of the matching installation using the snapshot
as `trk.db` without any WAL/SHM/journal companions. Inspect configuration and
resource compatibility with the matching binary. Do not fabricate a layout
marker, promote a project database or treat this as full tracker recovery.

### Uninstall

Ordinary uninstall removes the executable and any package-managed skill,
**not tracker data**. Finish sessions and stop workers and the queue first; deleting the
file does not stop running servers.

If you previously installed a Herdr panel, see [manual cleanup](herdr.md).
Removing trk does not uninstall Herdr or change its files.

| Binary channel | Removal |
| --- | --- |
| Release shell installer | Use its printed package removal command |
| Source installed by `./install.sh` | Remove only the printed `bin/trk` (staging does not register a Cargo package); for an older Cargo registration use `cargo uninstall trk-cli` |
| Direct Cargo install | `cargo uninstall trk-cli` |

Use the removal command for the exact installed bin directory. If you installed
just the executable manually, remove only that file. For a custom Cargo root,
use `cargo uninstall --root /original/install/root trk-cli`. Check `command -v trk`
for other installed copies. Removing a source checkout is separate and unnecessary.

Keep the tracker home (including its database, config, sessions and worktrees),
external resources and shared agent skill. Package-linked skills will be
dangling until the package is reinstalled in the same location. Reinstalling a
compatible binary can open existing tracker state without starting over. No `trk uninstall`
command deletes tracker data. Removing the tracker home, external config, skills, or worktrees
is a separate, explicit data-deletion decision; back up first and review uncommitted
work. Do not use `trk gc` as an uninstall step.
