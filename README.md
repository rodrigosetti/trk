# trk

[![Quick start](https://img.shields.io/badge/try_trk-quick_start-087E8B)](#quick-start)
[![CI on main](https://github.com/rodrigosetti/trk/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/rodrigosetti/trk/actions/workflows/ci.yml?query=branch%3Amain)
[![MIT license](https://img.shields.io/badge/license-MIT-555555)](LICENSE)

Track independent research and changes across Git checkouts in **one local
SQLite database**. `trk` is a Rust CLI for people and coding agents. No server,
repository registration or agent harness is needed to file work.

An issue can belong to one checkout or none. Both kinds share a dependency
graph, a dashboard and one waiting queue for concurrent gates. `trk run` can claim ready
work and launch an agent in the workspace its workflow requires.

`trk dashboard` opens the [live local web console](docs/install-upgrade.md#try-the-web-dashboard).
Paste the one-use code from the terminal. With a configured user email you
can file and triage issues, preview launches and steer sessions; otherwise
the console is read-only.
Use `--no-open` for a headless URL or `--json` for a snapshot.
[`trk dashboard --tailscale`](docs/install-upgrade.md#private-https-with-tailscale)
gives a trusted phone or laptop the same access over private HTTPS.
**Pairing can authorize code execution on the tracker host.**

**Try it:** press `/` to find visible work or `Ctrl`/`⌘`+`K` to jump to an exact
`#ID`. Press `G` for the blocker graph, `W` for Automation and `?` for shortcuts.
Follow the [browser walkthrough](docs/install-upgrade.md#try-the-web-dashboard)
to file a checkout issue, preview a launch and recover from an interrupted write.

**Beta software.** Keep backups of the tracker home. The versioned JSON envelope
(`schema_version` and error codes) is intended to be stable.
Config keys, seed prompts and the database schema across versions
may change without notice.

**Coming from project trackers?** Keep their binaries and data intact. `trk install`
does not import them. Follow the [human cutover runbook](docs/install-upgrade.md#human-cutover-runbook)
**before** replacing a coordinating executable or enabling new admissions.
For compatible per-user upgrades, finish sessions, stop workers and the queue,
and back up the complete tracker home before replacing the executable.
Review [legacy settings and upgrade steps](docs/install-upgrade.md#upgrading-existing-projects).
See [recovery and uninstall](docs/install-upgrade.md#recovery--rollback),
the [changelog](CHANGELOG.md), and [release steps](docs/development.md#releasing-trk).

## Prerequisites

- Building from source: Rust **1.89+** and Cargo ([rustup](https://rustup.rs));
  Python 3.9+, Git and tar for the source installer.
- Tracking only: no Git checkout, launcher or agent harness required.
  Configure global Git `user.email` before setup or set `[user] email` in the tracker config.
- Agent runs: an installed, authenticated harness. The optional
  [first managed run](docs/first-managed-run.md) walks through qualified local Rex
  with native omp, human onboarding, and verified landing. Explicit tmux, Herdr
  or `hc` profiles remain valid; foreground execution is attended, not an
  unattended lifecycle guarantee.
- Git-backed workflows: Git with `user.name` and `user.email` configured.

## Install

```sh
git clone https://github.com/rodrigosetti/trk.git
cd trk
./install.sh
```

Run from a human terminal. The binary goes in `$CARGO_HOME/bin` by default
(`~/.cargo/bin`); put that directory on `PATH`. On an existing per-user
installation, **finish sessions first** and follow the
[attended source upgrade](docs/install-upgrade.md#source--cargo-installation).
The same command stops only a running server, backs up and validates offline,
then offers to restart it. Enabled automation can run immediately on startup.

For native macOS arm64 and Linux x86-64 archives, check the notes on
[GitHub Releases](https://github.com/rodrigosetti/trk/releases) for **per-user** support.
The historical `v0.1.0` package uses project databases.
See [archive installation](docs/install-upgrade.md#release-archives) to inspect
and run the installer with an explicit version, without Rust or tracker setup.

## Quick start

```sh
trk install                            # once per user, from any directory
trk whoami                             # check tracker home and identity
trk fields                             # standard default: research
trk create "Compare embedded databases" --type research \
  --field question="Which database meets our latency target?" \
  --field scope="Compare SQLite and DuckDB on small local datasets."
trk list
```

`trk install` initializes `~/.trk/` and shared guidance at `~/.agents/skills/trk`.
It doesn't change the checkout. If setup found no email, set `email` under
`[user]` in `~/.trk/config.toml` before filing as a human. Repeating setup
preserves your data and settings. For a separate installation, export an
absolute `TRK_HOME` before setup and keep it set. The skill is shared under
`HOME`, even with a different `TRK_HOME`. Legacy `TRK_DIR` and `--dir` are
rejected; old user settings require review, not automatic inheritance.

### Add work in a checkout

In a Git checkout you trust, run:

```sh
trk fields --repo . --verbose          # standard default: change
trk create "Batch writes" --repo . --type change \
  --field scope="Group writes in one transaction." \
  --field acceptance_criteria="One failure rolls back the entire batch."
trk list --repo .                      # this checkout only
trk list 'repo=none'                   # independent work
trk ready                              # across the entire installation
```

No registration or approval step. `--repo .` (or `--repo PATH` from elsewhere)
selects the primary checkout, even from a linked worktree. **Selection trusts
its optional `.trk/config.toml`**, including executable instructions used by
later launches and automation. Review it like build tooling. Without `--repo`,
creation is independent even inside Git or an agent session. A type requiring
a checkout fails instead of guessing. See [configuration](docs/configuration.md).

Suppose the two commands returned `04kq7` and `8md2x`. Substitute your exact
case-sensitive IDs, including leading zeroes. No prefix, suffix matching or
branch name; write `#04kq7` for a mention in prose.

```sh
trk dep add 04kq7 --blocks 8md2x
trk show 8md2x                         # same issue from any directory
trk ready --repo .                     # excludes the blocked change
trk dashboard                          # local browser; starts the server on demand
trk server stop                        # stop this home's local server
```

`server stop` preserves sessions and automation settings. If a human enabled
the queue or workers, even `list`, `ready`, `show`, `whoami` or a dashboard
can restart the local server and resume work, **including automatic merges**.
Use `trk server status` to inspect without starting it.

A filter never hides a blocker from readiness checks. `trk edit ID` preserves
the association unless you explicitly use `--repo PATH` or `--clear-repo` on
eligible open work. `trk repo list` inventories referenced checkouts.

### Launch when ready

An issue's stored association selects its catalog, not your current directory.
Independent research runs in session scratch; a standard change uses a Git
worktree and branch such as `trk/8md2x`. Review the plan before launching.

`trk run` returns a compact launch receipt, including for `--dry-run` previews and
`--print` preparation. Use `trk run ID --dry-run --full --json` to inspect the full
redacted plan; delivery status is not agent acknowledgement or completion.
Retained plans remain available through `trk log ID --json` and
`trk show ID --verbose --json`.

For a first agent launch, follow [Your first managed run](docs/first-managed-run.md)
before enabling a watcher. It covers local Rex prerequisites, authentication,
configuration, and one inspected queue-driven merge. Tracking alone needs none
of those integrations; see [Issues and CLI basics](docs/issues.md#quick-start).

New normal installs write user settings in the tracker home's `config.toml` plus explicit schema-2
activation: `use = "std.compositions.local"` and an `[imports]` entry
`std = "builtin:standard@1"`, without copying standard agents, types or prompts.
`schema = 2` versions the grammar; `@1` identifies the packaged bundle API, not
fixed contents or backward compatibility. Bundle contracts may change between
releases within `@1`; review the
[current exports and filing fields](docs/config-schema-2.md#current-public-exports-and-required-filing-fields)
and explicitly migrate unusable references rather than relying on workflow fallback.
Use `trk install --bundle github` for PR landing (authenticated `gh` required),
or `--list-bundles` to list choices.
Both compositions activate eleven types: `change`, `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven require Git and receive landing recipes.
The default is `change` with a repository and `research` without one.
Research still requires a question and scope.
Local landing verifies the combined result before merging; empty `[run] verify`
skips verification, not merging.

`--from /path/to/bundle.toml` imports that canonical manifest as `custom` and
selects `custom.compositions.local`. Directory seeds are refused: supply an explicit
bundle manifest file. Neither custom-only nor `--minimal` installs implicitly
activate standard. Minimal installs write only schema 2 and identity settings.
The tracker configuration must explicitly declare
`schema = 2`; unsupported or unversioned configs are refused without writes.
Historical issues and pinned routing remain intact. See the
[upgrade procedure](docs/install-upgrade.md#upgrading-existing-projects).
For a conditionless wait on a decision, the same session can continue after reporting an
actual human chat reply; [chat resume](docs/waiting-and-queue.md#same-session-chat-resume)
is enabled by default and can be disabled with `[wait] chat_resume = false`.

For manual and gated waits, a human can run `trk resume <ID> --message "<your decision>"`
to continue the original live session. Add `--start-if-gone` only if you want a
new tracked session when the original is confirmed gone on this machine. See
[human-authorized resume](docs/waiting-and-queue.md#human-authorized-resume).
When chat resume is disabled, a chat reply alone will not continue the work: the
session must end its question with the exact issue-specific command returned by
`wait`, and repeat that command if the human answers only in chat.

**Safety:** discover eligible gates with `trk gates --issue ID`.
Inspect accepted inputs and evidence with `trk show ID` and preview the queue with
`trk queue run --all --dry-run`. Gate handlers are trusted executables; raw shell waits are unsupported.
Only humans start or stop supervision. Manual waits never execute.

For Claude Code, review [unattended permissions](docs/standard-compute.md#invocation-integrations-and-delivery)
and [adapter verification limits](docs/standard-compute.md#evidence-and-limits).

## Reference

Read the [published manual](https://rodrigosetti.github.io/trk/) for the complete guide,
or browse the chapter sources below.

- [Issues and CLI basics](docs/issues.md)
- [Glossary](docs/glossary.md)
- [Queries and saved views](docs/queries.md)
- [Installation and upgrades](docs/install-upgrade.md)
- [Your first managed run (optional)](docs/first-managed-run.md)
- [Waiting, queue, and session resume](docs/waiting-and-queue.md)
- [Sessions and the agent skill](docs/sessions.md)
- [Launcher profiles](docs/launchers.md)
- [Configuration, harnesses, and templates](docs/configuration.md)
- [Schema-2 authoring](docs/config-schema-2.md) and [standard compute](docs/standard-compute.md)
- [Web dashboard](docs/install-upgrade.md#try-the-web-dashboard)
- [Herdr launcher and old panel cleanup](docs/herdr.md)
- [Cleanup](docs/cleanup.md)
- [Development and implementation notes](docs/development.md)
- [Design and state machine](docs/design.md)
- [JSON API and errors](docs/json.md)

Licensed under the [MIT License](LICENSE).
