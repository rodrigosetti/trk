# Session liveness and claim recovery

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

During offline maintenance leave the home stopped. `trk server status --json`
does not start it. Once safe, ordinary reads can start the local server and
resume enabled workers and queue gates, including automatic merges.

First run `trk whoami --compact --json` and `trk show <ID> --with notes,runs,claims --json`
in the original managed environment. Match `home`, `db`, the exact run,
actor, current claim and generation. Without `--repo`, `whoami` reports user context;
use the issue and run records for the assigned repository or none. Compare
the recorded checkout, workspace, branch if any and launcher with
`trk show <ID> --verbose --json` and the actual session. A fresh preview
describes a new attempt, not the one being recovered.
A changed cwd, edited manifest or renamed checkout cannot redirect that attempt.
If the context no longer matches, stop assigned work and report the discrepancy;
do not relocate a worktree, substitute another clone or recreate scratch.

If a selector is rejected or the database changed, do not use a fresh install
or `repo move` to repair a session. Keep the matching binary and original
environment. After cutover use `trk import lookup OLD_ID --source TOKEN --json`
for historical inspection only. Imported claims, sessions, manual waits and
receipts are not authority to resume an old run, replay a handler or delete
an old worktree.

An import maintenance marker or interrupted switch requires the operator's
[rollback procedure](https://rodrigosetti.github.io/trk/install-upgrade.html#interrupted-activation-and-rollback).
Leave all writers stopped and preserve the journal, hidden originals, SQLite
companions and review. Never remove the marker. Only a human may use
`trk import rollback PLAN` to restore an interrupted or unwritten switch.
After new writes preserve both histories for reconciliation rather than
restoring over the new one. Human `trk import keep PLAN` lifts a freeze
without restoring anything and abandons automatic rollback for that cutover.

Terminal recovery needs the recorded local host and terminal. Rex uses the
pinned server and block; Herdr discovers exact terminals. Other named profiles
can configure optional `exists` argv using `{name}`, for example
`exists = ["tmux", "has-session", "-t", "{name}"]`: exit 0 means live, nonzero
means gone, and command errors or a missing/empty operation mean unknown.
Unknown liveness never permits automatic wake, CLI-authorized delivery,
replacement or reaping. Failure checks reopen instead. Wakes and human
CLI resume require the pinned delivery route; eligible manual chat reports
perform neither liveness probing nor delivery.
For unknown liveness or a missing profile, inspect the retained attempt and repair
only its independently verified original profile/endpoint. Do not borrow another
profile's operations, guess a launcher from the address, or treat unknown as gone.
Preserve work and reconcile uncertain resources before asking the human to use
the normal reopen/relaunch path; do not create a duplicate or remove unrelated
resources. Inspect history with `trk show <ID> --with runs,claims --json`,
`trk log ID --json` or `trk runs ID --json` (including `delivery.inbox`)
without requiring the old launcher to be online.

For an eligible gate wake, the queue may already have reserved or started a
replacement (`[queue] start_if_gone`, default `true`). Read the exact gate
disposition and retained runs before asking a human to start anything.

For a waiting issue whose original session is confirmed gone locally, a human
can opt in to `trk resume <ID> --message "<instructions>" --start-if-gone --json`.
This is an ordinary tracked launch, not claim restoration. If launch fails after
claiming, inspect the current issue and run before retrying: it may be open or a
launch may still be pending. Resolve pending or uncertain launches before starting
another session.

`trk reap` acts installation-wide, leaving waiting, unknown and pending launches
alone. Terminal liveness does not prevent normal claim lease expiry. For an
ordinary lease, use `trk renew <ID> --json` before expiry when needed.

Managed sessions renew automatically. After confirmed lease expiry, the same live
supervisor attempts recovery on its next renewal tick, without an agent command,
token or human approval. It retains the original assigned run, actor, routing and
wake count with a fresh lease and authority generation; it starts no replacement.
The issue must be open and ready, its latest claim expired for that run, with no
current owner, revocation or replacement, and available original worker capacity
if worker-owned.

Recovery uses the immutable supervisor process binding recorded at launch:
host, PID and kernel birth identity. Actor labels, paths, run IDs and another live
terminal cannot replace that evidence. Unsupported inspection and old sessions
without evidence refuse. Keep `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID` intact.
Managed authority follows the current generation; do not pin one. Verify the
restored claim before continuing. A stale explicit generation refuses.

The supervisor reports transient database failures and retries; an inconclusive
probe is not proof of ownership loss. Proven replacement or revocation is surfaced.
Waiting, resume and wake remain normal session transitions, not ownership loss or
expiry recovery. Ordinary `claim` and `renew` rules are unchanged. Never use `claim`
or `--force` to reclaim a launched identity. If recovery cannot restore ownership,
follow the reported hint and ask a human to inspect before launching a replacement.
