# trk

A local issue tracker and coding-agent launcher in one Rust binary. Project state lives
in `.trk/`; humans use the CLI, and agents use a per-issue MCP server. `trk run` claims
an issue and starts an agent session through a configured available launcher, preparing
a Git worktree when the issue type requests one and Git is available. Waiting conditions
form a serialized queue that can verify and land the work.

**Beta software.** Keep backups of project state. The versioned JSON envelope
(`schema_version` and error codes) and MCP tool names are intended to be stable.
Config keys, seed prompts, the database schema across versions, and the Herdr mod
may change without notice.

**Upgrading:** finish active sessions, stop the queue, and back up the full `.trk/`
directory and shared configuration before replacing the binary through its installation
channel. Before reinstalling projects, migrate any legacy `[check]` settings using the
[upgrade manual](docs/install-upgrade.md#upgrading-existing-projects).
Retain each project's install source: `--preset local`/`github`, `--minimal` for shared
resources, or the original `--from DIR`. Plain `trk install` selects `local` and adds
missing project files even without `--force`, potentially shadowing shared definitions.
See [recovery and uninstall](docs/install-upgrade.md#recovery--rollback),
the [changelog](CHANGELOG.md), and [release steps](docs/development.md#releasing-010).

## Prerequisites

- Building from source: Rust **1.89+** and Cargo ([rustup](https://rustup.rs));
  Git to clone the source checkout.
- Tracking only: no launcher or agent harness required; projects can live outside Git.
  Set `[user] email` in configuration or configure Git `user.email` for your identity.
- Agent runs: an installed, authenticated harness, such as Claude Code (`claude`),
  omp, Codex, OpenCode, or pi. Use tmux, [Herdr](https://herdr.dev), or `hc` as a
  launcher, or `trk run ID --foreground` without one.
- Git-backed workflows: Git with `user.name` and `user.email` configured.

## Install

```sh
git clone https://github.com/rodrigosetti/trk.git
cd trk
./install.sh
```

The binary goes in `$CARGO_HOME/bin` when set, otherwise `~/.cargo/bin`;
put that directory on `PATH`.

Native macOS arm64 and Linux x86-64 archives are published on
[GitHub Releases](https://github.com/rodrigosetti/trk/releases). See
[archive installation](docs/install-upgrade.md#release-archives) for supported
systems, checksums, and installation without Rust.

## Quick start

```sh
cd /path/to/your/git-repo
trk install                            # implicit --preset local
# Set [run] verify in .trk/config.toml to your project's test command.
trk create "Fix the login timeout" --type bug -d "Reproduce the timeout and fix its cause." --run
trk sessions
trk queue run --watch
```

Installation detects available launchers and harnesses. `--run` saves the issue and
starts its agent in a dedicated worktree. Leave `trk queue run --watch` running in a spare
terminal: it runs waiting conditions and returns failures to the session when possible.
Use `trk dashboard` for a live overview.

The `local` preset merges into the base branch without review or approval;
`[run] verify` is its sole verification command, and empty skips verification.
Use `trk install --preset github` for PR landing; it requires installed,
authenticated `gh` (installation warns if missing). Both presets provide `change`
(default) and `bug` through the implementer in worktrees inside Git (session directories
outside Git), `research` through the researcher, and `ops` through the operator,
both without worktrees. Bug guidance
requires reproducing first, recording the root cause, and a regression test.
Ops covers running-service operations with a before/after record, notes before
state-changing commands, and direct user approval for destructive or irreversible
actions. Repository fixes become follow-up `change` issues; ops closes with the
operation's outcome, without a landing recipe.
Existing configurations and legacy types are kept; follow the
[migration procedure](docs/install-upgrade.md#upgrading-existing-projects) to change
the default type and landing setting manually.
For a conditionless wait on a decision, the same session can continue after reporting an
actual human chat reply; [chat resume](docs/waiting-and-queue.md#same-session-chat-resume)
is enabled by default and can be disabled with `[wait] chat_resume = false`.

Without a condition, a human can also close the issue, reopen it for a new session,
or run `trk resume <ID> "<your decision>"` to continue the live waiting session.
When chat resume is disabled, a chat reply alone will not continue the work: the
session must end its question with the exact issue-specific command returned by
`wait`, and repeat that command if the human answers only in chat.

**Safety:** agents write conditions that run later, unattended, **as you**. Inspect an
issue's full command with `trk show <ID>` or preview all currently queued commands,
including those not yet due, with `trk queue run --all --dry-run` before starting a watcher.

For Claude Code, see the [unattended permission policy](docs/configuration.md#claude-code-permissions)
and [live verification notes](docs/development.md#notes-on-the-implementation).

## Reference

Read the [published manual](https://rodrigosetti.github.io/trk/) for the complete guide,
or browse the chapter sources below.

- [Issues and CLI basics](docs/issues.md)
- [Glossary](docs/glossary.md)
- [Queries and saved views](docs/queries.md)
- [Installation and upgrades](docs/install-upgrade.md)
- [Waiting, queue, and session resume](docs/waiting-and-queue.md)
- [Sessions and the agent skill](docs/sessions.md)
- [Launcher profiles](docs/launchers.md)
- [Configuration, harnesses, and templates](docs/configuration.md)
- [Herdr dashboard](docs/herdr.md)
- [Cleanup](docs/cleanup.md)
- [Development and implementation notes](docs/development.md)
- [Design and state machine](docs/design.md)
- [MCP tool contract](docs/mcp.md)
- [JSON API and errors](docs/json.md)

Licensed under the [MIT License](LICENSE).
