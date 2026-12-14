# Cleaning up closed issues

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Clean up closed issues

```bash
trk gc --dry-run --json                   # preview closed-as-done resources
trk gc <ID> --json                        # collect one closed issue's resources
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

GC also collects the tracker home's `sessions/<uuid>/` for historical local agent claims without a terminal
or worktree. UUID ownership is required; symlinked directories, paths escaping `sessions/`
and directories containing the current working directory are skipped. Internal symlinks are
removed without following targets. Herdr ownership files are retained while terminal cleanup
is skipped. Profile-specific files outside the session directory are not collected.
Existing worktrees must be below the configured directory, never the primary or current
checkout. Git removals are not forced; only the managed issue branch is deleted with `-d` after
its recorded issue worktrees are removed or absent. A primary-checkout cwd establishes
neither worktree nor branch ownership.

Read each issue's `session`, `session_dir`, `worktree` and `branch` status and reason;
nonempty `items` identify individual terminals or paths and are otherwise omitted.
`removed`, `absent` and `skipped` are resource outcomes, not lifecycle changes.
With `--dry-run`, `data.dry_run` is true and `removed` with a `would remove ...` reason means
planned, not deleted. Dry runs write no notes, reserve no targets and record no completion.
Real removals append caller-attributed notes; already-absent resources normally add none.
The first successful legacy-hc recovery also writes a claim-bound receipt for proven absence;
later GC rechecks hc rather than trusting that receipt as continued absence.
See [the command reference](reference.md) for the output shape and recovery safeguards.
