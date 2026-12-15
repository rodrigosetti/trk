# Agent instructions

## Required workflow

- Track work with the installed `trk` and its matching skill. Select or create the issue before changes. Confirm `trk whoami --json` and `trk show ID --with runs,claims --json` before assigned work. Preserve the inherited installation, actor and run. Verify your active claim and generation before changes and after any wake. Record progress, evidence and outcome on the issue.
- With per-user trk, search globally for existing work, then use `trk fields --repo . --type TYPE --json` and `trk create --repo . ... --json` for changes to this checkout, including follow-ups. From elsewhere substitute its path. Selection trusts the primary checkout's `.trk/config.toml`, including executable instructions. Omission files independent work, even inside Git. Use the exact returned ID, never a branch, prefix or suffix.
- No repository registration or per-checkout setup. `trk ready` spans one graph; `trk ready --repo .` narrows the view, not dependency or claim checks. `trk show ID` and `trk run ID` use the stored association, not the invoking directory.
- Before launching implementation confirm the issue names this repository and `trk run ID --dry-run --full --json` selects the intended workspace and landing. Independent research may use scratch and notes; it grants no repository-change authority.
- Start all implementation work through `trk run <ID> --json`. Sessions must work in the dedicated Git worktree on the issue-specific branch created by `trk run`, not in the primary checkout.
- After `trk run` successfully launches an issue session, that session exclusively owns implementation, verification, commits, and landing. The launcher tracks only issue creation and handoff, then reports the launch and stops. Do not retain implementation todos, poll progress, or edit the issue's worktree unless explicitly asked to intervene.
- Do not work or commit directly on `main` unless the user explicitly asks for or authorizes it. A general request to implement a change or commit it is not authorization to work on `main`.
- Before editing, verify the current branch and worktree. If you are on `main`, move the work to a dedicated worktree before making changes unless explicitly authorized otherwise.
- Keep changes and commits in the issue worktree. After implementation, verification and evidence are complete, submit the selected named landing gate with `trk wait` (`--gate local-merged` for verified local delivery). Do not author a shell condition or close the issue as done before landing.
- Queue-performed merges requested through the selected landing gate are explicitly authorized and require no additional user approval. Let the human-controlled serialized queue integrate, verify and publish; do not merge into `main` directly or start/stop the queue from the session. On gate attention, inspect the restored claim or reopened state and repair only with an active claim.

## Self-hosting

- An old project session must finish with its original CLI and `TRK_DIR`. Never redirect it to a build from this checkout. If binary, skill or installation disagree, stop and report it. After migration, preserve `TRK_HOME`; translate historical IDs with `trk import lookup OLD_ID --source TOKEN --json`.
- Per-user guidance comes from the installed package or `trk install` under the user's home. Edit `skills/trk` in source, never an active generated copy. Check generation in a disposable home; report stale checkout skills that shadow shared guidance for human review.
- Keep candidate binaries, build outputs, disposable homes (`HOME` **and** `TRK_HOME`), databases and independent Git fixtures inside the issue worktree. Use isolated test processes, never a live launcher, worker or tracker as a fixture. Do not install over the coordinating CLI, migrate live state or control supervision. The [cutover](docs/install-upgrade.md#human-cutover-runbook) belongs to the human operator.
