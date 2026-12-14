## Cleaning up closed issues

Closing retains the terminal, session directory, worktree and branch; use explicit garbage collection after work has landed:

```sh
trk gc --dry-run --json                   # preview all closed-as-done issues
trk gc 04kq7 --json                    # clean up one issue
trk gc --older-than 7d --abandoned --json # include abandoned issues closed over a week ago
```

`trk gc [ID...] [--legacy-hc] [--dry-run] [--abandoned] [--older-than DURATION] [--json]` defaults to
closed-as-done issues; `--abandoned` also includes abandoned issues. It never collects open,
claimed or waiting issues, and serializes cleanup with the waiting queue.
All historical claims are considered, but only resources on this host are eligible.

GC snapshots candidates in a short database transaction, then revalidates each issue
before reserving it for removal. Reopened or reclaimed issues invalidate the snapshot
and are skipped, even if closed again before GC reaches them. While a target's removal
is in progress, reopening that target is refused with a retry hint. Other issues'
writes, including claim renewals, remain available: Git and launcher commands run
outside database transactions. Results and cleanup notes are recorded in a second
short transaction. Reservations are released with queue ownership, including when a
later runner recovers a dead holder's lock.

Once every recorded resource is removed or proven absent, GC records completion.
Automatic `trk queue run` cleanup passes skip completed issues without probing their resources
again. Any skipped resource or failed operation keeps the issue eligible for retry;
reopening clears completion. Explicit `trk gc ID` still re-inspects completed issues.
Dry runs do not record completion or reserve issues.

After upgrading from GC that did not collect session directories, previously completed
issues with agent claims are made eligible for one more automatic cleanup pass.

Sessions use each historical claim's pinned launcher, never today's selection order.
Terminals without a recorded launcher profile are normally skipped, including during
`trk queue run --watch` cleanup passes; their independently owned Git resources remain eligible.
GC invokes a generic profile's optional `close` operation only after its recorded
`exists` operation confirms the terminal is present. Missing probes or command
errors leave liveness unknown: GC skips the terminal, not treating it as absent
or trying another profile. Restore that profile's liveness probe and retry
`trk gc ID --dry-run` before cleanup. Herdr retains dedicated-space
cleanup for worktree sessions, protecting your current space and other issues'
active or waiting sessions. Shared project-space sessions record their ownership:
closing marks only the issue tab, and GC closes only the recorded issue terminal's
pane, preserving the dashboard, project space, other issue tabs and user-created
splits. Uncertain ownership is skipped rather than deleting a tab or space.
The last pane of the last native tab is retained because closing it would also
close the shared project space.

Native Rex cleanup removes only the recorded owned block on its pinned server,
not the surviving project session, windows or unrelated blocks. Pretty GC output
labels launcher resources `terminal`; the JSON compatibility key remains `session`.
Its `removed` outcome describes the owned resource, not an entire Rex session.

Historical claims whose working directory canonically resolves to the
local primary checkout (including symlink aliases) do not establish ownership of a
disposable worktree or managed issue branch; their sessions remain eligible, and they do not
block cleanup of actual issue worktrees recorded by other claims.
Already-missing worktree paths are reported as absent before deletion-boundary checks,
even outside today's configured directory. Existing worktrees are removed only below
the configured worktree directory, never the primary checkout or current worktree.
Git worktree removal is not forced;
branch deletion uses `git branch -d` in the primary checkout, only for the managed issue branch
and only after all recorded issue worktrees are removed or absent. Dirty or locked
worktrees, unmerged branches, existing outside-directory worktrees and other unsafe or
refused targets are reported as skipped. A missing directory's remaining Git registration
can still prevent branch deletion; GC does not force or prune it.
Runs without a recorded issue worktree have no worktree or branch resources for GC to
collect; their recorded sessions remain eligible for normal session cleanup.

GC also removes `.trk/sessions/<uuid>/` for every historical local agent claim,
including runs without a terminal or worktree. Directory cleanup is normally independent
of terminal and Git cleanup, but obeys the same issue eligibility, host, age, reservation
and dry-run gates. If terminal cleanup is skipped and the session directory contains
Herdr ownership metadata (`herdr-session.json`), or its presence cannot be checked,
GC retains the directory so a later terminal cleanup can prove ownership. The
`session_dir` outcome reports `skipped` with the reason
`session directory retained while terminal cleanup is skipped`: this is deliberate
metadata retention, not a failed directory deletion.
Only UUID session IDs establish directory ownership. Symlinked session directories,
paths resolving outside `.trk/sessions/` (including through a symlinked sessions root),
and directories containing the current working directory are skipped. Symlinks inside
a collected directory are removed without following their targets. Skipped directories
keep the issue eligible for a later cleanup pass.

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

`--legacy-hc` requires at least one explicit issue ID. It asserts independently verified
provenance; terminal spelling, aliases and today's default launcher are not evidence.
It never selects a launcher profile or changes cleanup for claims with a named profile.
All normal eligibility, host and resource-safety gates remain in force. Your current
`HC_TERMINAL_ID` and other issues' active or waiting terminal identities are protected.

Recovery inventories sessions with `hc ls --all --json`, matching only the exact recorded
address, never an alias or name. A valid inventory without that address proves absence;
an unavailable, failed or malformed inventory does not. For a present address,
`hc get ADDRESS --json` must confirm the exact address, a finished state, and the claim's
working directory (or project root when none was recorded). Its argv must contain the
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
`reason`. Session, session-directory and worktree outcomes include `items` only when
the collection is nonempty, identifying each `terminal` / `space` or `path` with its own
status and reason. An omitted `items` field means there are no per-resource entries,
not that the resource outcome is missing: all four outcomes remain present with
their status and reason. Dry runs write no notes and remove nothing: planned removals
use `removed` with a `would remove ...` reason and `dry_run: true`.
Real removals append caller-attributed notes; rerunning when resources
are already absent adds no cleanup notes, except for the first successful legacy-hc
recovery receipt described above.

