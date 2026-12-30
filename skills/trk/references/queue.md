# Waiting queue operations

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Run the waiting queue

One queue runs compatible gates concurrently across the installation. Starting in a checkout
does **not** restrict a pass to that repository. Each wait uses its own accepted
repository (or none), workspace, handler and gate settings.
Manual waits never execute; independent timers need
no Git. A real pass can publish changes, wake or replace sessions, close issues
and clean up resources. Check authorization and scope first.

In the installation only, `[queue] concurrency` defaults to 8 and
`[queue.pools]` defaults to `build = 2`, `github = 4`, `production = 2`.
All limits are positive and independent of worker slots. One slot is kept for
timers unless concurrency is 1. Standard local landings on one Git repository
serialize through publication. Custom gates run alone unless their trusted
definition sets `locks`. Inspect `gates --issue ID` for the contract and
`queue run ID --dry-run --json` for pinned keys and current capacities.
Named resources and pools span repositories. Never supply locks as inputs. The
server refills as work finishes and new gates become due. Waiting for capacity
does not start a timeout or spend retries or wakes. Never infer a start time
from scan order or a deadline.

```bash
trk queue list --json             # manual and gated waits
trk queue schedule --json         # read-only, including future and stalled checks
trk queue locks --json            # resource holders and reasons for delay
trk queue status --json           # same scheduler view plus intent and health
trk queue run --json              # run due named gates within the same limits
trk queue run <ID> --json         # select one named gate; isolated retry schedules still apply
trk queue run --all --json        # include not-yet-due gates, except isolated script retries
trk queue run --dry-run --json    # preview gates and eligible cleanup without changing anything
trk queue run --no-gc --json      # run gates without automatic cleanup
```

Inspect `data.scheduler` on `schedule`, `locks` and `status`. Compare
`global`, `non_timer` and `pools` used/limit. `operations` shows held keys, issue IDs, stage and
timing; `checks[].admission` (also `waiting.admission` on `trk show ID --json`)
shows requested keys, pool, due scan order and blockers. Match `holders` to
issue IDs across repositories. A `lock` on `global` requires exclusive
access; `global_capacity` and `pool_capacity` indicate full slots. `fairness`
protects earlier competing work; `deadline_lane` reserves room for timers.
For `recovery`, report uncertain ownership to the human; never remove locks.
Use `show` for evidence, not `schedule` or `locks`.

Dry runs report `would_run` with the gate and any preview problem, not a gate
observation. In a real pass inspect `data.results[].result` for each lifecycle
and delivery outcome separately from the gate's observation or runner error:

| Result | Outcome |
| --- | --- |
| `passed` | Satisfied gate with valid completion evidence closed the issue as done. |
| `deferred` | Repair or continuation awaits worker capacity (`wake.status: "deferred"`). No restored claim. Do not repeat the gate. |
| `pass_woken` | Satisfied gate restored the original claim and delivered continuation. Issue remains claimed for pending work, not closed. |
| `pass_replaced` | Satisfied gate started a tracked replacement for pending work. |
| `pass_reopened` | Satisfied gate could not restore or deliver continuation; issue reopened with evidence and pending work. |
| `retry` | Pending observation leaves the issue waiting for its next scheduled check. |
| `woken` | Needs-attention observation or runner error restored the original claim and delivered repair work. |
| `replaced` | Needs-attention observation or runner error started a tracked replacement for repair. |
| `replacement_failed` | Replacement was reserved but start was not confirmed. Inspect the run before retrying. |
| `failed` | Needs-attention observation or runner error reopened work rather than restoring its original session. |
| `skipped` | Issue changed during the condition or wake delivery. |

Repair results include a bounded observation summary or runner-error
diagnostic in `output`, not combined stdout/stderr. Compatibility `exit` values
are pending `75`, needs attention `1`, satisfied `0`, runner error `null`; these
are not process exits or substitutes for structured evidence. An actual nonzero
handler exit, including 75, is a runner error. Historical journal entries remain
unchanged. Only one pass owns the queue at a time. `"busy": true` means the
pass could not acquire ownership; inspect `holder` and any already completed
results. The holder may be another pass, GC or restoration. For a stale
holder, ask a human to check the runner and all execution process groups on the recorded
host before using `trk queue unlock`. Never remove locks manually.

Checks and closing without agent work do not need worker slots. Deferred
wakes survive restart and take priority over fresh launches when eligible.
The server delivers them even for paused workers. See [waiting](waiting.md#waiting-for-a-worker-slot).

`[queue] start_if_gone` defaults to `true`, including when omitted. It applies
to repair and continuation wakes only when the tracked local original is
confirmed gone. The replacement retains worktree, worker ownership and wake
budgets. An uncertain launch retains its claim; inspect `trk show ID --with
notes,runs,claims` and the launcher before attempting another start. Set
`start_if_gone = false` to reopen rather than replace; human resume is unchanged.

`[queue]` settings belong to the user installation, not repository overlays.
One-shot passes do not enable the watcher. Human start/stop decisions persist
across server lifetimes. `dashboard --revive-queue` is an optional human-only
retry, not required after restart.

Humans can use `trk queue start [--pause DURATION] [--no-gc]` (default pause `30s`)
to activate the queue on the local server (starting it if needed), or adopt an
existing watcher (manual adoption adds no supervision). It executes
conditions in the background and normally returns after watcher registration,
but can succeed with only a live supervisor during startup or retry; it needs no
spare terminal. `trk queue stop` persists disabled intent immediately, cancels
retries, and waits for active gates to finish with their normal timeouts. It
does not start new checks or interrupt them after a delay. The terminal shows
draining progress; `--json` emits only the final receipt. A human can interrupt
verified local checks with `trk queue stop --force`, including from another
terminal during a drain. The dashboard has separate Stop and Force stop
controls. Workers keep scheduling, and remote runners are reported, not signalled.
Start refuses until the old watcher stops. Start/stop and foreground
`trk queue run --watch` are human-only; agents must not call or impersonate them.

Agents may inspect `trk queue status --json`: `enabled`, `set_by`, `set_at`
describe persisted intent; `status` and nullable `runner` and `supervisor` describe
observed liveness, with `log_path` and durable nullable `last_failure` for diagnostics.
States are `running` (enabled/idle), `working` (live runner owns the condition pass),
`restarting` (enabled/live supervisor/no runner), `draining` (disabled, watcher
or coordinator still stopping), `stopped` (disabled/no runner),
`down` (enabled/no runner or supervisor) and `unmanaged` (disabled/idle runner).
Failed queue loops restart after 10s, doubling to a 5m cap; 5m stable running
resets the streak. Stop or disable cancels retries without recording a failure.
Failure fields are `at`, `message`, nullable `exit`/`signal`, `consecutive_failures`
and nullable `next_retry_at`; history survives replacement and stop, while the
retry timestamp clears. Supervisor identity is `pid`, `host`, `started_at`,
`heartbeat_at`; start's nullable runner `pid` and `supervisor_pid` both refer
to the local server for automatic checks. A manual watcher has no
`supervisor_pid`. `pid: null` with a non-null `supervisor_pid` means supervisor-only
startup or retry, not a ready runner or failed start. Re-read `queue status --json`
for a non-null `runner`; `restarting` means no runner, and
`last_failure.next_retry_at` identifies a pending retry. Due conditions remain
stalled with no ETA until a runner is live; a live runner does not mean conditions
have finished.
`trk server stop` waits for admitted gates, launches and requests without changing
intent or ending sessions. `trk server stop --force` interrupts server-owned
checks; it still lets admitted launches and store work finish.
Every local server start resumes enabled workers and checks using saved operators,
pause, cleanup policy and pending retries. Even tracking reads and dashboards can
start the server and trigger automatic merges. They grant no control to the reader.
To inspect without starting it, use `trk server status --json`, `trk queue status
--json` and `trk server logs`. If checks stay down, report any other owner or
failure to the human; never remove locks.

A manual watcher started while disabled stays unmanaged until it observes enabled
intent; after that it exits at a disabled boundary, including idle polling.
Remote managed watchers likewise stop at a disabled boundary. Foreground re-exec
retains runner identity. `trk queue log [-n N|--lines N] [-f|--follow]`
shows the last 20 lines by default; following is long-running. The tracker home's `queue.log`
is truncated in place above 1 MiB at start, watch-pass boundaries, idle polls and
heartbeats, not a hard per-write cap. Log and control files belong to the
installation, not a working tree.

Non-ID passes also clean up all eligible closed-as-done issues, including manual closes,
under the same queue lock and safety rules as `trk gc`. Abandoned issues are excluded.
`[queue] gc = true` and `gc_grace = "1h"` default even when omitted; the grace is a minimum
age since closure, not a cleanup deadline. `--no-gc` disables cleanup for the whole
invocation, including watch; explicit-ID conditions never clean up resources. Dry runs only preview:
no conditions run, resources are not removed and cleanup notes are not written.
Cleanup errors are advisory and never change condition outcomes or exit status.
Optional `data.gc` contains `dry_run`, manual-GC-shaped `issues`, and optional `errors`
strings; it is absent when there are no eligible issues or errors. Pretty output
adds one line per issue with removals (planned removals for dry runs); skips and their
reasons are shown once per issue per run, not on every watch pass.
