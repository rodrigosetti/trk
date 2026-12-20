## Cleaning up closed issues

Closing an issue does not delete its terminal, session directory, worktree
or branch. The waiting queue can collect eligible resources automatically;
use `trk gc` to preview or collect them explicitly. First confirm the intended
installation with `trk whoami --compact --json` (`home` defaults to `~/.trk`, overridden
by `TRK_HOME`). Substitute the exact issue ID for `04kq7`, including the zero.

```sh
trk gc --dry-run --json                   # preview all closed-as-done issues
trk gc 04kq7 --dry-run --json            # preview just this issue
trk gc 04kq7 --json                      # collect its eligible resources
trk gc --older-than 7d --abandoned --json # include abandoned issues closed over a week ago
```

`trk gc [ID...] [--legacy-hc] [--dry-run] [--abandoned] [--older-than DURATION] [--json]` defaults to
closed-as-done issues; `--abandoned` also includes abandoned issues. It never collects open,
claimed or waiting issues, and serializes cleanup with the waiting queue.
Without IDs the selection spans the entire installation, regardless of the
current directory. There is no `--repo` filter. Inspect `trk show 04kq7 --with
runs,claims --json` for the recorded owners. A live run, outstanding worker
attempt or active check prevents collection. An imported claim or run, an
archive, an issue ID, a manual claim's cwd or a UUID in an actor name is not
a deletion grant. A later local run on an imported issue can supply ownership
evidence only for its own resources.

GC snapshots candidates in a short database transaction, then revalidates each issue
before reserving it for removal. Reopened or reclaimed issues invalidate the snapshot
and are skipped, even if closed again before GC reaches them. While a target's removal
is in progress, reopening that target, relocating its repository or claiming an overlapping
resource is refused with a retry hint. Other issues'
writes, including claim renewals, remain available: Git and launcher commands run
outside database transactions. Results and cleanup notes are recorded in a second
short transaction. Reservations are released with queue ownership, including when a
later runner recovers a dead holder's lock.

Once every recorded resource is removed or proven absent, GC records completion.
Automatic `trk queue run` cleanup passes skip completed issues without probing their resources
again. Any skipped resource or failed operation keeps the issue eligible for retry;
reopening clears completion. Explicit `trk gc ID` still re-inspects completed issues.
Dry runs do not record completion or reserve issues.

The [queue](waiting-and-queue.md#landing-and-running-the-queue) defaults to
`gc = true` and `gc_grace = "1h"` under `[queue]` in `TRK_HOME/config.toml`.
Its automatic passes exclude abandoned issues. `trk queue run ID` never sweeps;
`--no-gc` suppresses the sweep for a pass or watcher. Explicit `trk gc` does
**not** wait for the queue's grace period. Use `--older-than` to set a minimum
age for that invocation.

Shared gate executables and historical operation journals, attempts and receipts under
`$TRK_HOME/checks` are retained. For gated history, `gate_artifacts: skipped` reports
the `wait_id` and count of recorded `attempts` per wait. It does not prevent completion
of disposable-resource cleanup.

Terminal cleanup uses the recorded launcher for the run, never today's selection
order or a same-named profile from another checkout. A changed control profile
does not authorize cleanup; restore the original operations in the original scope.
Terminals without a recorded launcher profile are normally skipped, including during
`trk queue run --watch` cleanup passes; their independently owned Git resources remain eligible.
GC invokes a generic profile's optional `close` operation only after its recorded
`exists` operation confirms the terminal is present. A normal nonzero probe
exit reports absence; a missing probe, spawn error or signal leaves liveness
unknown. GC skips unknown terminals rather than trying another profile. If
the profile lacked `exists` or `close` at launch, adding it now cannot change
the recorded control fingerprint. Inspect the terminal manually. After any
recovery, preview again with `trk gc ID --dry-run`. Herdr retains dedicated-space
cleanup for worktree sessions, protecting your current space and other issues'
active or waiting sessions. Shared project-space sessions record their ownership:
closing marks only the issue tab, and GC closes only the recorded issue terminal's
pane, preserving the project space, unrelated tabs (including old panels) and user-created
splits. Uncertain ownership is skipped rather than deleting a tab or space.
The last pane of the last native tab is retained because closing it would also
close the shared project space.

Native Rex cleanup removes only the recorded owned block on its pinned server,
not the containing Rex session, other windows or unrelated blocks. Pretty GC output
labels launcher resources `terminal`; the JSON compatibility key remains `session`.
Its `removed` outcome describes the owned resource, not an entire Rex session.

### Workspaces and session files

GC checks the original repository ID, canonical primary and physical Git common directory
against the run and the checkout on disk. A missing, moved or replaced checkout means
**skipped**, not a search in the current directory. `trk repo move` does not rewrite
old runs. Restore the original checkout or inspect the retained files manually.

The default worktree is `$TRK_HOME/worktrees/<repository-id>/<issue-id>`. GC uses the
actual path and branch recorded at launch, including custom roots, not today's settings.
The directory must still be the same linked worktree on that branch. GC skips reused
paths, symlinks, the primary and current worktrees, overlapping live attempts and dirty
or locked worktrees. It never forces Git removal or prunes stale registrations.
Move any files you need to keep outside disposable resources first, including
ignored files that Git's status check does not report. After the worktrees
are gone, `git branch -d` still requires a merge into the upstream or, without
one, `HEAD`. A missing or replaced branch reflog leaves branch identity uncertain,
so the branch is retained.

GC removes the run's original `$TRK_HOME/sessions/<run-id>` directory, including
scratch for work with no repository. Save durable findings in notes or link
external deliverables before closing; scratch files are disposable. A scratch-only
run owns no Git resource. GC checks creation
evidence, not just the directory name. Replaced directories, symlinked roots, the current
working directory and sessions still needed for terminal cleanup are skipped. Internal
symlinks are removed without following their targets. A live or uncertain run supervisor
prevents collection. Runs predating creation evidence may need manual inspection.

New session directories and newly created harness-file directories are owner-only
(`0700`); generated files, including profile-specific files outside the session
directory, are written owner-readable/writable only (`0600`), also when overwriting
an existing file. This protects MCP configuration, which can contain secrets expanded
from the launching environment. GC does not remove profile-specific files outside
the session directory; legacy files retain their permissions until rewritten or
collected.

### Recovering historical hc sessions

For historical claims with a NULL or empty launcher profile, explicitly select issue IDs
and opt in only after independently verifying that the sessions came from `hc`:

```sh
trk gc 04kq7 --legacy-hc --dry-run --json
trk gc 04kq7 --legacy-hc --json
```

`--legacy-hc` requires at least one explicit canonical issue ID. It asserts
independently verified provenance for local history only; imported resources
remain ineligible. Terminal spelling, aliases and today's default launcher are not evidence.
It never selects a launcher profile or changes cleanup for claims with a named profile.
All normal eligibility, host and resource-safety gates remain in force. Your current
`HC_TERMINAL_ID` and other issues' active or waiting terminal identities are protected.

Recovery inventories sessions with `hc ls --all --json`, matching only the exact recorded
address, never an alias or name. A valid inventory without that address proves absence;
an unavailable, failed or malformed inventory does not. For a present address,
`hc get ADDRESS --json` must confirm the exact address, a finished state, and the claim's
working directory (or the associated primary checkout when none was recorded).
If neither is known the terminal is skipped. Its argv must contain the
exact `TRK_ACTOR=<actor>` word for that claim; shell command strings are split on ASCII
whitespace for this check. Only a finished session with matching identity is removed,
using `hc rm ADDRESS --json`. Live, ambiguous, mismatched or unavailable sessions are
skipped; recovery never kills a live session.

A successful real removal or proven absence appends a structured, GC-only note receipt:
`gc_session: {claim: ID, terminal: ADDRESS, host: HOST, backend: "hc"}`.
The receipt is bound to that historical claim; its original launcher and all other claim
data remain unchanged. Later ordinary GC and pending condition cleanup passes consult the receipt
and recheck `hc`, allowing an absent session to be reported without repeating the
missing-profile warning. Completed issues are omitted from automatic cleanup passes as above.
A receipt is not proof of continued absence or a general launcher override.
Failed or skipped recovery writes no receipt, and dry runs neither mutate resources nor
write notes.

JSON uses the normal envelope with `data: {dry_run, issues}`. Each issue has `id` and
`session`, `session_dir`, `worktree`, `branch` outcomes with `status` (`removed`, `absent`, `skipped`) and
`reason`. Nonempty `items` identify individual resources, with `run_id` and nullable
`repository_id` for managed runs, plus `terminal` / `space`, `path` or `branch` and their own
status and reason. An omitted `items` field means there are no per-resource entries,
not that the resource outcome is missing: all four outcomes remain present with
their status and reason. Dry runs write no notes and remove nothing: planned removals
use `removed` with a `would remove ...` reason and `dry_run: true`.
Real removals append caller-attributed notes; rerunning when resources
are already absent adds no cleanup notes, except for the first successful legacy-hc
recovery receipt described above.

