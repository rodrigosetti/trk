# Cleaning up closed issues

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Clean up closed issues

Without IDs, `trk gc` considers eligible issues across the whole installation,
including independent work and other repositories. The caller's checkout and
dashboard filters never limit collection. Preview the exact selection first.

```bash
trk gc --dry-run --json                   # preview closed-as-done resources
trk gc <ID> --dry-run --json              # inspect one issue's recorded resources
trk gc <ID> --json                        # collect that issue's resources
trk gc --older-than 7d --abandoned --json # also include abandoned issues older than a week
```

Closing retains terminals, session directories, worktrees and branches until manual or eligible
automatic cleanup. Only closed-as-done issues are eligible by default; manual `--abandoned`
also includes abandoned issues. Open, claimed and waiting issues are never collected.
GC considers all historical claims but only local-host resources. It snapshots, revalidates
and reserves targets in short DB transactions; Git and launcher commands run outside them.
Reopened or reclaimed targets are skipped; reopening during removal requires a retry.
Skipped resources keep the issue eligible for later cleanup. Explicit `trk gc ID` re-inspects
even completed issues; automatic cleanup skips completed issues.

Sessions use each claim's pinned launcher. Herdr matches exact terminals, never titles.
Dedicated-space cleanup protects the caller's current space and other issues' active/waiting
sessions. In shared project spaces GC removes only the recorded owned pane, preserving the
dashboard, project space, other tabs and user splits. Uncertain ownership and the last pane
of the last native tab are skipped. Missing launcher profiles are normally skipped.
`--legacy-hc` requires explicit issue IDs and independently verified hc provenance; terminal
spelling, aliases and today's launcher defaults are not evidence. Preview recovery with
`trk gc <ID> --legacy-hc --dry-run --json`; never bypass skipped safety checks.

GC uses the installation's recorded local runs, not your cwd or today's defaults.
Inspect `trk runs ID --json` for the original workspace, session directory and
checkout identity. Neither a primary-checkout cwd nor a manual claim grants
ownership of a Git worktree. The original `TRK_HOME/sessions/<run-id>/`
directory can be collected even for independent scratch; actor text or a UUID
alone is not ownership. Replaced or symlinked paths,
current directories, live attempts and uncertain owners are skipped. Internal symlinks
are removed without following targets. Missing, moved or mismatched primary checkouts
are not retargeted. The repository ID, primary path and physical Git common
directory must agree. Git must confirm the recorded linked worktree and branch.
No forced removal or pruning; branch deletion requires matching reflog identity
and uses `-d` only after worktrees are removed or absent.
GC retains imported history, archives, user settings and gate evidence. A `gate_artifacts`
skip is informational; it does not block completion of disposable-resource cleanup.

Read each issue's `session`, `session_dir`, `worktree` and `branch` status and reason;
nonempty `items` identify individual terminals or paths and are otherwise omitted.
`removed`, `absent` and `skipped` are resource outcomes, not lifecycle changes.
With `--dry-run`, `data.dry_run` is true and `removed` with a `would remove ...` reason means
planned, not deleted. Dry runs write no notes, reserve no targets and record no completion.
Real removals append caller-attributed notes; already-absent resources normally add none.
The first successful legacy-hc recovery also writes a claim-bound receipt for proven absence;
later GC rechecks hc rather than trusting that receipt as continued absence.
See [the command reference](reference.md) for the output shape and recovery safeguards.
