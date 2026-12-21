# trk

A software factory in a single Rust binary.

[![Watch the trk web dashboard tour](docs/media/dashboard.jpg)](https://rodrigosetti.github.io/trk/media/dashboard.mp4)

The tour follows a blocker across repositories, previews an agent run, and opens the waiting queue.

- **Track work across repositories.** Keep tasks with or without a Git checkout in one local tracker, and link blockers even when they belong to different repos.
- **Run coding agents in isolated Git worktrees.** Preview the checkout, workspace and landing plan before launch.
- **Oversee checks and landing.** See what’s waiting, what passed and what needs attention in the web dashboard or CLI.

## Quick start

For a fresh source install, you’ll need Git, Rust 1.89+ with Cargo, a C toolchain, and Cargo’s bin directory on `PATH`. Already using trk? Read [upgrades](docs/install-upgrade.md) before replacing it.

```sh
git clone https://github.com/rodrigosetti/trk.git
cd trk
cargo install --locked --path crates/trk-cli
trk install
trk dashboard
```

Paste the one-use code from your terminal into your own browser, then select **New issue**. If the dashboard is read-only, [set your email](https://rodrigosetti.github.io/trk/dashboard.html#open-the-dashboard). Leave the checkout blank for independent work, or select a Git checkout you trust.

The binary includes the CLI, local server and web UI. You don’t need an agent to track issues. To launch one, follow [Your first managed run](https://rodrigosetti.github.io/trk/first-managed-run.html) to set up a launcher and a signed-in coding agent.

[Manual](https://rodrigosetti.github.io/trk/) · [Downloads](docs/install-upgrade.md#installation) · [MIT License](LICENSE)
