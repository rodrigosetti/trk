# Get started with trk

A software factory in a single Rust binary.

Use trk to track issues, dependencies and notes across Git repositories or
without a checkout. The CLI and browser share a local tracker. When you’re
ready to automate coding work, trk can give each repository change its own
Git worktree and track the checks that must pass before it lands.

Start with the [web dashboard and video tour](dashboard.md), or follow the
[CLI quick start](issues.md#quick-start) if you prefer the terminal.

## Install and open trk

[Install the binary](install-upgrade.md#installation) from a current release
archive or from source. The binary includes the local server and web UI. You
need a browser for the dashboard, but not a separate frontend or coding agent.
If replacing an existing installation, read the [upgrade guide](install-upgrade.md)
before using the new binary with your data.

From your own terminal, initialize a fresh tracker and open the dashboard:

```sh
trk install
trk dashboard
```

Paste the one-use terminal code into the browser at the printed address. If you
can’t make changes, [configure your email and pair again](dashboard.md#open-the-dashboard).

## File your first issue

1. On **Issues**, select **New issue**. Leave the checkout blank to start with
   independent work. With the standard setup, choose **Research** (`research`),
   enter a title such as “Compare email providers”, and fill in the question and
   scope.
2. Select **Preview**, then **Confirm**. Open the issue to see its details, add
   a note, or link a blocker. The issue is also visible from `trk list`.
3. To file a code change, choose a trusted Git checkout, then select **Trust
   and load**. Review its `.trk/config.toml` first: it can specify commands that
   trk will execute later. With the standard setup, a **Change** (`change`) asks
   for a scope and acceptance criteria. You can filter the board by repository
   without hiding cross-repository blockers.

## Run an agent when you’re ready

This is optional. [Your first managed run](first-managed-run.md) sets up a
launcher and authenticated coding agent, then walks through a real change and
verified local landing. From a ready issue, **Preview launch** shows the
checkout, workspace and landing plan before you start anything. In a terminal,
`trk run ID --dry-run --full` previews the plan for the exact issue ID.

Open [**Queue**](dashboard.md#watch-checks-and-landing) to see waiting checks and
results, or use `trk show ID` and `trk queue status`. With verified local landing,
trk integrates the current base, runs any configured verification, and lands the
verified revision only if the checks and publication safeguards pass. See
[waiting, queue and resume](waiting-and-queue.md) for the landing policies and
what to do when a check needs attention.
