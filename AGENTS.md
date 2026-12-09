# Agent instructions

## Required workflow

- Track all work in `trk`. Create or select the relevant issue and claim it before making changes; record progress and the outcome on that issue.
- Start all implementation work through `trk run <ID> --json`. Sessions must work in the dedicated Git worktree on the issue-specific branch created by `trk run`, not in the primary checkout.
- After `trk run` successfully launches an issue session, that session exclusively owns implementation, verification, commits, and landing. The launcher tracks only issue creation and handoff, then reports the launch and stops. Do not retain implementation todos, poll progress, or edit the issue's worktree unless explicitly asked to intervene.
- Do not work or commit directly on `main` unless the user explicitly asks for or authorizes it. A general request to implement a change or commit it is not authorization to work on `main`.
- Before editing, verify the current branch and worktree. If you are on `main`, move the work to a dedicated worktree before making changes unless explicitly authorized otherwise.
- Keep changes and commits in the issue worktree. After implementation, verification and evidence are complete, submit the selected named landing gate with `trk wait` (`--gate local-merged` for verified local delivery). Do not author a shell condition or close the issue as done before landing.
- Queue-performed merges requested through the selected landing gate are explicitly authorized and require no additional user approval. Let the human-controlled serialized queue integrate, verify and publish; do not merge into `main` directly or start/stop the queue from the session. On gate attention, inspect the restored claim or reopened state and repair only with an active claim.
