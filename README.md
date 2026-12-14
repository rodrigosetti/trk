# trk
 
[![Quick start](https://img.shields.io/badge/try_trk-quick_start-087E8B)](#quick-start)
[![CI on main](https://github.com/rodrigosetti/trk/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/rodrigosetti/trk/actions/workflows/ci.yml?query=branch%3Amain)
[![MIT license](https://img.shields.io/badge/license-MIT-555555)](LICENSE)

A local issue tracker and coding-agent launcher in one Rust binary. Project state lives
in `.trk/`; humans and agents use the same CLI. Managed and unmanaged agents share the trk skill. `trk run` claims
an issue and starts an agent session through a configured available launcher, preparing
a Git worktree when the issue type requests one and Git is available. Named waiting gates
form a serialized queue that can verify and land the work; manual waits never execute.

[![A real trk dashboard tour in a fictional Harbor project](docs/media/dashboard/preview.gif)](docs/dashboard-tour.md)

[Complete tour and local playback](docs/dashboard-tour.md) ·
[Offline player](docs/media/dashboard/index.html) · [Asciicast](docs/media/dashboard/tour.cast)

**Beta software.** Keep backups of project state. The versioned JSON envelope
(`schema_version` and error codes) is intended to be stable.
Config keys, seed prompts, the database schema across versions, and the Herdr mod
may change without notice.

**Upgrading:** finish active sessions, stop the queue, and back up the full `.trk/`
directory and shared configuration before replacing the binary through its installation
channel. Before reinstalling projects, migrate any legacy `[check]` settings using the
[upgrade manual](docs/install-upgrade.md#upgrading-existing-projects).
Ordinary upgrades preserve existing configuration mode and resources; they do not
migrate unversioned projects to schema 2. Retain `--minimal` or the original
`--from` source where applicable. `--force` is destructive reseeding, not migration.
See [recovery and uninstall](docs/install-upgrade.md#recovery--rollback),
the [changelog](CHANGELOG.md), and [release steps](docs/development.md#releasing-010).

## Prerequisites

- Building from source: Rust **1.89+** and Cargo ([rustup](https://rustup.rs));
  Git to clone the source checkout.
- Tracking only: no launcher or agent harness required; projects can live outside Git.
  Set `[user] email` in configuration or configure Git `user.email` for your identity.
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

The binary goes in `$CARGO_HOME/bin` when set, otherwise `~/.cargo/bin`;
put that directory on `PATH`.

Native macOS arm64 and Linux x86-64 archives and a verified per-user shell
installer are published on [GitHub Releases](https://github.com/rodrigosetti/trk/releases).
See [archive installation](docs/install-upgrade.md#release-archives) to inspect
and run the installer with an explicit version, without Rust or project setup.

## Quick start

```sh
cd /path/to/your/git-repo
trk install                            # implicit --bundle local for a new project
# Set [run] verify in .trk/config.toml to your project's test command.
trk create "Fix the login timeout" --type bug \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out." --run
trk sessions
trk queue run --watch
```

Installation detects available launchers and harnesses. `--run` saves the issue and
starts its agent in a dedicated worktree. Leave `trk queue run --watch` running in a spare
terminal: it runs waiting conditions and returns failures to the session when possible.
Use `trk dashboard` for a live overview.

Use the exact ID returned by `trk create`, such as `04kq7`. The ID is a
case-sensitive string; the corresponding new Git branch is `trk/04kq7`.

`trk run` returns a compact launch receipt, including for `--dry-run` previews and
`--print` preparation. Use `trk run ID --dry-run --full --json` to inspect the full
redacted plan; delivery status is not agent acknowledgement or completion.
Retained plans remain available through `trk log ID --json` and
`trk show ID --verbose --json`.

For a first agent launch, follow [Your first managed run](docs/first-managed-run.md)
before enabling a watcher. It covers local Rex prerequisites, authentication,
configuration, and one inspected queue-driven merge. Tracking alone needs none
of those integrations; see [Issues and CLI basics](docs/issues.md#quick-start).

New normal installs write full project and machine settings plus explicit schema-2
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
activate standard. Minimal installs write schema 2 with identity/base settings
and shared-user inheritance. Every project config must explicitly declare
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

**Safety:** discover eligible standard or custom project gates with `trk gates --issue <ID>`.
Inspect accepted inputs and evidence with `trk show <ID>` and preview the queue with
`trk queue run --all --dry-run`. Gate handlers are trusted executables; raw shell waits are unsupported.

For Claude Code, see the [unattended permission policy](docs/configuration.md#claude-code-permissions)
and [live verification notes](docs/development.md#notes-on-the-implementation).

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
- [Herdr dashboard](docs/herdr.md)
- [Cleanup](docs/cleanup.md)
- [Development and implementation notes](docs/development.md)
- [Design and state machine](docs/design.md)
- [JSON API and errors](docs/json.md)

Licensed under the [MIT License](LICENSE).
