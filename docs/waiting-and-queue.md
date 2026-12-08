## Waiting and the waiting queue

Use `trk wait ID --gate NAME --param NAME=JSON --reason TEXT` for an eligible
named gate, or `trk wait ID --reason TEXT` for a manual decision. `trk queue`
defaults to `list`; `queue run` executes due checks, and human-only `queue start`
launches a detached runner.

A reason-only request accepts an explicit `manual` wait: it needs no executor,
has no due time and is never checked, even by `queue run --all`. Manual requests
reject `--every` and explicit `--on-pass` options, including `close`, without
releasing the claim. Shell conditions (`--condition` / `-c`) remain a separately
labelled `legacy_shell` compatibility path, not named gates or manual waits.

JSON schema 8 gives each accepted wait a stable `wait_id`, lifecycle revision,
acceptance time, original claim and `pending_work`. Replacing a wait allocates a
new identity. Restored claims expose their immediate human/chat or exact-result
cause; durable evidence remains readable after restart without rerunning a check.

### Reading evidence and recovering work

`trk show ID` identifies the wait kind, selected gate, queue state and due time,
last check, outcome, summary, declared fact labels and approved links when
available. `trk show ID --json`, `trk queue --json`, `trk queue schedule --json`
and `trk dashboard --json` expose stored acceptance and evidence; reads never run
a handler or refresh a provider. Manual waits have no due time or result.
A gate's due time is eligibility, not a guaranteed start or a successful check.
After waiting ends, show/list/dashboard retain the latest accepted gate's result
as optional `gate_result`, including after reopening or failed delivery. A newer
manual wait or an unobserved replacement hides older results. This historical
evidence is not proof of a current claim or its restoration cause.

Keep these separate:

- **Pending work** is the accepted reason for continuing. A satisfied prerequisite
  wakes that work; it does not complete the issue or satisfy its landing obligation.
- **Gate evidence** records `pending`, `satisfied` or `needs_attention`, or an
  execution/protocol runner error. The last-check timestamp belongs to that exact
  stored attempt, not the current page refresh.
- **Disposition and wake/delivery** record what trk did with the result. A missing
  session, wake limit or failed send does not turn satisfied evidence into a gate
  failure, or erase a real gate failure. Delivery is not acknowledgement or completion.

Start recovery by reading the issue and timeline:

```sh
trk show orch-4kq --json
trk log orch-4kq --json
trk runs orch-4kq --json
```

Then follow the current state, not an older successful wait:

| Current state | Recovery |
| --- | --- |
| Claimed by the restored original session | That claimant inspects the exact result, repairs the reported problem or finishes pending work, then accepts a new wait or closes when actually done. Other sessions must coordinate, not take over. |
| Waiting; original session can continue | A human runs `trk resume orch-4kq --message "Inspect the recorded result and continue" --json`. This restores the claim before delivery; it does not rerun the gate. |
| Waiting; original session is unavailable | A human runs `trk reopen orch-4kq -m "Recover the recorded result and pending work"`, then `trk run orch-4kq --json` for a tracked replacement. |
| Open after failed delivery or restored-lease expiry | A human runs `trk run orch-4kq --json`; do not use resume on an open issue. |
| Closed | Review the completion evidence; reopen only if work remains, then start a replacement. |

An agent that is waiting has no active claim and cannot resume itself, replace its
wait or reopen its own launched wait to bypass authorization. The only chat path
is the original **manual** waiting session reporting a genuine unmarked human
reply with `trk resume orch-4kq --chat-reply --message "verbatim human reply" --json`,
when chat resume is enabled. Gate results, notes and tracker deliveries are not
human replies. Only a human may grant another successful pass-wake with
`trk resume orch-4kq --allow-pass-wake --message "Continue once more" --json`.

If queue ownership blocks recovery, inspect `trk queue status --json`; wait for
live work to finish. Only after verifying the old runner and process group have
stopped may a human use `trk queue unlock`. Never clear a live or uncertain lock.
Recovery preserves evidence; it never automatically replays a completed check.

### Named gates and custom handlers

Use `trk gates --issue ID --json` to inspect the gates eligible for the issue's
selected workflow and landing, their typed inputs, permissions, origins, display
schema and disabled reasons. Discovery never executes handlers or probes credentials.
A definition existing in a manifest does not make it eligible.

```sh
trk gates --issue orch-4kq --json
trk wait orch-4kq --gate gates.report --param 'report="build-42"' \
  --reason "Publish after the report is ready" --json
```

Each `--param NAME=JSON` supplies a JSON value, not shell text. Quote JSON strings
as above; integers are unquoted. Unknown, repeated, missing, out-of-range and
wrong-type inputs fail before releasing the claim. Parameters cannot override
trusted handler context or the recorded issue, workflow, repository and session.
`--gate` and legacy `--condition` are mutually exclusive; `--param` requires a
gate. Named waits require a nonblank reason and reject `--force`. Prerequisite
gates always wake for pending work; `--on-pass close` cannot turn one into a
completion gate. Existing wake-route and same-session restoration rules still apply.

A project may define an executable gate and opt its workflow into it:

```toml
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
gates = ["gates.report"]

[gates.report]
description = "Observe the project report"
purpose = "prerequisite"
parameters = { report = { type = "string", required = true, description = "Report identifier", max_bytes = 64 } }
permissions = ["report:read"]
handler = { kind = "executable", argv = ["./bin/report-gate"], protocol = "gate-v1", context = { service = "reports.example.com" } }
display = { fields = [{ key = "ready", label = "Ready", type = "boolean" }], link_hosts = ["reports.example.com"] }
interval = "5m"
timeout = "30s"
```

The executable must already exist and be executable. Relative paths resolve from
the manifest declaring the handler, stay inside that directory and execute with
that directory as cwd: the example lives at `.trk/bin/report-gate`.
No PATH search, shell interpolation,
inline-command fallback or gate-name-specific execution is used. Acceptance
records the canonical executable path, SHA-256 content identity, definition
fingerprint, validated inputs, separate trusted context and display schema.
Current configuration and executable identity are rechecked before and after
execution; changed or revoked handlers cannot supply a usable observation.

All handlers use the same `gate-v1` JSON stdin/stdout protocol. The request separates
literal `inputs`, trusted `context` and runner-owned `execution` metadata (issue,
wait/revision, attempt, start time, definition fingerprint, timeout and output limits).
Write exactly one JSON result to stdout, for example:

```json
{"protocol":"gate-v1","outcome":"pending","summary":"Report is still running","facts":{"ready":{"type":"boolean","value":false}}}
```

Outcomes are `pending`, `satisfied` and `needs_attention`. Facts must match the
declared display schema; links are restricted to its allowed hosts. A nonzero
exit, timeout, excessive output or invalid result is a runner error, never a
successful observation. Completion additionally requires independently verified
broker evidence matching the selected landing and receipt contract; a handler's
self-reported permission or attestation does not authorize completion.

`--every` overrides a repeating gate's interval in whole seconds. A nonrepeating
deadline gate rejects it. Relative deadline inputs are resolved once at
acceptance and retained across retries and restart, not extended by queue passes.
Manual waits have no handler and remain unexecuted even with `queue run --all`.

### Timer prerequisites

The standard `timer` gate is optional for repository changes, notes and service
operations. It resumes stated pending work; elapsed time never completes an issue
or replaces its required landing gate.

```sh
trk wait orch-4kq --gate timer --param 'after="20m"' \
  --reason "Inspect report after cooldown" --json
# Alternatively, use --param 'at="2026-12-06T14:00:00Z"'.
```

Supply exactly one positive fixed duration (`ms`, `s`, `m`, `h`, `d`, `w`) or
RFC3339 instant with a known explicit offset. Invalid dates, missing/unknown
offsets, leap seconds, unsupported precision and overflow fail with the claim
intact. Absolute instants normalize to UTC; past instants are immediately due.
The relative delay binds once to a durable deadline. The queue schedules that
deadline without a sleeping handler; forced early checks remain pending at the
same deadline, and a restarted overdue queue wakes the original eligible session.
`--every` and `--on-pass close` are rejected.

One successful pass-wake is allowed per original session across all gates.
Changing the deadline, gate or wait reason does not reset it. To request another,
enter a manual decision wait; only a human can explicitly grant one further wake:

```sh
trk resume orch-4kq --allow-pass-wake --message "Inspect the report once more" --json
```

That authorization is recorded separately and consumed atomically by the next
successful pass-wake restoration. Ordinary human resume and chat-report resume
never replenish the allowance; pending observations and failure wakes do not
consume it. Delivery failure or restored-lease expiry reopens pending work, not
completion.

### Opt-in isolated production observations

`std.gates.production-check` is exported but absent from every default workflow.
It is a prerequisite: success wakes the original session to finish its recorded
pending work, never completes the issue. Importing it grants no execution authority.
An operator must separately provision a disposable isolated executor and an
authenticated observation broker, then explicitly bind that policy in the **project**
configuration. Imported manifests and user defaults cannot enable it.

```toml
[workflows.ops_observation]
extends = "std.workflows.service_operation"
gates = ["std.gates.timer", "std.gates.production-check"]

[routes.ops]
agent = "std.agents.operator"
workflow = "workflows.ops_observation"

[gate_execution."std.gates.production-check"]
enabled = true
workflows = ["workflows.ops_observation"]
context = "production-readonly-v1"

[gate_executors.production-readonly-v1]
enabled = true
argv = ["/operator/provisioned/observation-transport"]
policy_id = "reviewed-readonly-policy-v1"
# Replace with the immutable image/interpreter digest attested by the operator.
image_digest = "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
target = "approved-health-snapshot"
audience = "observation-broker"
read_scopes = ["metrics:read"]
egress = "observation-broker-only"
audit_identity = "production-observer"
isolation = { disposable = true, unprivileged = true, no_host_access = true, readonly_image = true, bounded_resources = true, broker_only_egress = true, readonly_broker = true, workload_identity = true, secret_free = true }
limits = { cpu_ms = 1000, memory_bytes = 67108864, scratch_bytes = 1048576, processes = 8, requests = 4 }
```

These attestations are operator statements about an independently enforced boundary,
**not switches that create a sandbox**. Do not enable a profile for a local shell,
an unrestricted container, a read-only database login, or an adapter that merely
inspects script syntax. The executor must verify current isolation, target and
broker authority on every execution, refusing revoked or unverifiable policy.
No production write credential may exist in the guest. The broker must enforce
method/resource allowlists, read semantics (including side-effecting “reads”),
bounded non-sensitive models and request/query cost limits. Short-lived workload
credentials remain inside the trusted executor/broker, never guest environment,
files, argv, script contents, results or tracker history.

```sh
trk wait orch-ops --gate production-check --script-file health-check.sh \
  --reason "Inspect the healthy snapshot and record rollout findings" --json
```

The file is read once, bounded to 16 KiB of UTF-8, and stored as immutable content
plus SHA-256. Do not put secrets in submissions: immutable scripts are retained
in issue history. A subsequent path edit cannot change the accepted script.
`--script-file` supplies the unique required script parameter; another submission,
manual waiting, legacy conditions and `--on-pass close` are rejected.

The same boundary applies to any custom gate declaring a script parameter:
one required script, prerequisite purpose and exactly `script:observe` permission.
The operator binding resolves gate and workflow identities, not display names.
Acceptance pins the executable transport, policy, limits and definition. Missing,
disabled or incomplete isolation/target/read authority fails before claim release;
later policy or executable changes cause a runner error. No local execution fallback
exists. Attempts run for at most 30 seconds or the lower project/definition timeout,
with 16 KiB stdout/stderr bounds and a 2 KiB summary limit.

#### Operator transport protocol

The fixed pinned transport receives one bounded JSON object on stdin:
`protocol = "script-executor-v1"`, `script = {content, sha256}`,
`context = {context, profile}`, and runner-owned `execution` metadata including
`wait_id`, `revision`, `attempt_id`, `recovery`, wall/output limits and definition
fingerprint. The profile contains the operator-bound target, audience, scopes,
image digest, audit identity, isolation attestation and resource ceilings, not argv
or host workspace paths. The transport receives no inherited tracker, home or
credential environment; only a fixed system PATH. It must obtain its own
authenticated operator context without handing credentials to the guest.

The transport must durably reserve the attempt before execution, authenticate and
pin current policy, enforce all declared limits, verify the script digest, and
return this exact response shape on successful observation:

```json
{"protocol":"script-executor-v1","wait_id":"wait-id","revision":1,"attempt_id":"attempt-id","script_sha256":"64-lowercase-hex-digest","policy_id":"reviewed-readonly-policy-v1","target":"approved-health-snapshot","exit_code":0,"summary":"unhealthy_replicas=0"}
```

All identity fields must match this request's accepted binding. The summary must
already be secret-free; trk additionally redacts known inherited secret values
and strips terminal controls. Do not return raw guest stdout, dumps or credentials.
Transport/authentication/limit failures return nonzero and become runner errors,
not fabricated script exits. No extra fields or tool requests are accepted.
The pinned bundle handler receives only verified evidence, never submitted code;
the standard handler maps script exit 0 to satisfied, 75 to pending, others to
needs attention. The guest cannot grant authority by printing a result.

A pending observation permits a fresh **scheduled** attempt with a new ID and fresh
workload identity under the same policy. Explicit queue IDs and `--all` do not
bypass that schedule. Completed observations are reused for delivery, not rerun.
After interruption, the transport receives the **same attempt ID**, `recovery=true`
and `script=null`: it must query its durable receipt without executing anything.
An absent/indeterminate receipt must fail nonzero. Loss of a response, notification
failure or restored-claim expiry never authorizes replay. A replacement must inspect
the digest, evidence, policy and pending work and explicitly accept a new wait.
Dry-run obtains no credentials and invokes no transport or script.

### Legacy shell conditions

These examples are for explicitly reviewed compatibility waits, not the standard
bundle's landing workflow. Prefer its discovered `local-merged` or `pr-merged`
gate for new branch delivery. Reading or migrating an old command never executes
it; deliberately running its queue entry does.

```sh
# Merge your branch only after verifying the merged result in the issue worktree.
local_condition=$(cat <<'CONDITION'
cd "$TRK_WORKTREE" || exit 1
git merge --no-edit "$TRK_BASE" || { git merge --abort 2>/dev/null; exit 1; }
if [ -n "$TRK_VERIFY" ]; then
  sh -c "$TRK_VERIFY" || exit 1
fi
cd "$TRK_REPO" || exit 1
[ "$(git branch --show-current)" = "$TRK_BASE" ] || exit 1
git merge --ff-only "$TRK_BRANCH" || exit 1
CONDITION
)
trk wait orch-4kq -r "verify and merge into base branch" --condition "$local_condition"

# Done once the PR is merged; wake for conflicts or failed head-commit CI.
# gh's built-in jq filter reads the head commit's check runs and statuses.
# Retry transport failures up to three attempts, two seconds apart; other errors fail now.
pr_condition=$(cat <<'CONDITION'
error_file=$(mktemp) || exit 1
trap 'rm -f "$error_file"' 0
attempt=1
while :; do
  if result=$(gh pr view 12 --json state,baseRefName,mergeable,headRefOid,statusCheckRollup --jq '
  if .state == "MERGED" then "merged"
  elif .state == "CLOSED" then "PR closed without merging"
  elif .mergeable == "CONFLICTING" then "PR conflicts with base branch \(.baseRefName)"
  else
    .headRefOid as $head |
    [.statusCheckRollup[]? |
      select(
        (.__typename == "CheckRun" and .status == "COMPLETED" and
          (.conclusion | IN("FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"))) or
        (.__typename == "StatusContext" and (.state | IN("FAILURE", "ERROR")))
      ) |
      "\(.name // .context): \(.conclusion // .state) \(.detailsUrl // .targetUrl // "")"
    ] |
    if length > 0 then "CI failed on head \($head):\n" + join("\n")
    else "waiting" end
  end
  ' 2>"$error_file"); then
    break
  fi
  case "$(cat "$error_file")" in
    *"error connecting to "*|*"i/o timeout"*|*"TLS handshake timeout"*|*"connection refused"*|*"connection reset by peer"*)
      if [ "$attempt" -lt 3 ]; then
        attempt=$((attempt + 1))
        sleep 2
        continue
      fi
      ;;
  esac
  printf "%s\n" "could not read PR status" >&2
  cat "$error_file" >&2
  exit 1
done
case "$result" in
  merged) exit 0 ;;
  waiting) exit 75 ;;
  *) printf "%s\n" "$result"; exit 1 ;;
esac
CONDITION
)
trk wait orch-4kq -r "PR 12 merged" --every 10m -c "$pr_condition"

# Waiting on a person: no condition. A human can close, resume the live session, or reopen.
trk wait orch-4kq -r "SQLite or Dolt?"

trk queue                     # list waiting issues and their conditions
trk queue schedule            # inspect running, queued, future and stalled conditions
trk queue schedule --json     # the same read-only schedule snapshot for scripts
trk queue run                 # run the conditions that are due, one at a time
trk queue start               # human-only: enable and launch/adopt a detached watcher
trk queue status              # inspect intent and live runner without changing anything
trk queue log --follow        # follow the detached runner's log
trk queue stop                # human-only: disable and stop local watchers
trk queue run --watch         # optional foreground watcher; stays attached to this terminal
trk queue run orch-4kq        # run one now
trk queue run --dry-run       # preview conditions and eligible cleanup without changing anything
trk queue run --no-gc         # run conditions without automatic cleanup (also works with --watch)
trk queue unlock        # human-only stale-lock recovery; inspect/stop old conditions first
trk list state=waiting    # what is waiting, on what, and when its condition runs next
```

The PR example retries connection failures and dial, TLS handshake, or read timeouts
within each condition run, not across queue passes. After three failed attempts it
fails with `could not read PR status` and the actual error; authentication,
permission, and other query errors fail immediately. Pending checks and unknown
mergeability remain waiting unless a conflict, failed head CI, or closed-unmerged
PR is present. Review threads and merging remain manual unless a person asks.

To continue work after a successful condition instead of closing immediately, set
`--on-pass wake` on that wait:

```sh
trk wait orch-4kq -r "PR merged; publish the release afterward" -c "$pr_condition" --on-pass wake
```

`--on-pass close` is the default, including when omitted; `wake` requires a condition.
On exit 0, wake restores the same eligible live session's claim with a fresh lease
before delivering the passed-condition message and pending reason. Finish that pending
work, then explicitly close the issue. This successful pass wake neither consumes
the failure-wake budget nor changes `wake_count`, even when `[queue] max_wakes = 0`.
The same session cannot request another successful pass-wake without explicit
one-shot human authorization (`resume --allow-pass-wake`).

Wake-on-pass admission rejects sessions with no statically routable wake target
(missing terminal, unknown/nonlocal host, or unavailable launcher/send configuration).
It does not probe live terminal availability at admission; a session can disappear
before the condition finishes.
Rejected admission leaves the active claim intact. Use `--on-pass close` for an
intentional headless wait: success closes; failure reopens with output and a wake
diagnostic when no route is available.

Condition results and recorded executions carry a separate structured `wake` diagnostic:
`status`, human-readable `detail`, and nullable `next_action`. Missed wakes explain
the specific routing, liveness, budget or delivery problem rather than treating an
automation failure as a human decision. Diagnostic notes survive condition-history
retention; dashboards apply them only to the matching lifecycle revision.

If that session cannot be restored or delivery fails, the issue opens with a note
that the condition passed and the wait reason remains pending work. Expiry of the
restored claim's lease also opens it with that pending-work note. No replacement
session is launched. Until closed as done, this issue does not count as a done blocker.
A dependent using `mode=any` may still be ready through another done blocker.

When a restored claim expires or wake delivery fails, tracker history retains that
claim's immediate condition result, pending reason and failure output, or its
specific resume instructions. A previous passed wait is not the current result.
Use `trk show ID --json` and `trk log ID --json` to recover this handoff without
the old terminal, then `trk run ID --json` to start a tracked replacement on the
open issue. Inspect and repair the recorded failure before choosing a new wait;
recovery does not automatically rerun the old condition.

Human-readable condition output, including `--watch`, uses cyan issue IDs and activity/waiting
labels, green successes, yellow warnings/skips, and red failures. Status text and glyphs
remain visible without color. Styling follows the CLI's terminal detection: `NO_COLOR`
(even empty), `--no-color`, or redirected stdout disables it. JSON/JSONL remain unstyled;
`--watch` retains its human-readable progress stream even with a JSON format selected.
Previewed shell commands and paths are not colored.

`--watch` wakes for the earliest `next_run_at`, polling the store every 250ms
to notice new or changed waits. On an idle watcher, due conditions normally start
within about a second, including the immediately due first condition after `trk wait`.
Conditions remain serialized: work becoming due during a running condition waits behind it.
`--watch PAUSE` remains accepted (default `30s`, minimum `1s`): it bounds idle
sleep and sets the automatic cleanup cadence, rather than delaying due conditions.
Forced passes (`--all` or an explicit ID) and `--dry-run` repeat on that cadence
instead of continuously replaying unchanged work.

Without a condition, the human can close the issue if nothing remains, reopen it for a new
session, run `trk resume <ID> --message "<your decision>"` to continue the live waiting
session, or reply in that same session's chat for the agent to report through `trk resume <ID> --chat-reply --message "verbatim human reply"` when chat resume is enabled (the default; see below).
The conditionless `trk wait` result includes the CLI command with the real issue id.
When `[wait] chat_resume = false`, the session must say plainly that a chat reply alone
will not continue the work and end its chat question with that exact command.
If the human replies only in chat while chat resume is disabled, the session repeats
the command rather than only recording a note.

Chat-resume refusals follow the current state: an open issue needs a human-started
tracked replacement (`trk run ID`), not `trk resume`; a closed issue needs review
and reopening only if work remains. A different claimant requires coordination.
Waits with conditions still require explicit human CLI authorization to resume early.

After each non-ID one-shot pass, `trk queue run` automatically cleans up all eligible
closed-as-done issues, including manual closes, under the same queue lock and safety
gates as `trk gc`. In watch mode it cleans up initially, then on its own `PAUSE` cadence;
early condition wakes do not trigger extra cleanup passes, and an empty queue does not stop cleanup.
Abandoned issues are excluded. `[queue] gc = true` and `gc_grace = "1h"` are the defaults,
also when those keys are missing. The grace is a minimum age since closure, not a cleanup
deadline: cleanup waits for a later pass and may skip unsafe resources. `trk queue run ID`
never performs cleanup; `--no-gc` disables automatic cleanup for the whole run or watch session.
`--dry-run` previews cleanup without removals or cleanup notes. Cleanup errors are advisory
and do not change condition outcomes or exit status. JSON includes optional `data.gc` with
`dry_run`, manual-GC-shaped `issues`, and optional `errors` strings, omitted when there
are no eligible issues or errors. Pretty output shows one line per issue with removals;
skips and their reasons are shown once per issue per run, rather than on every watch pass.

### Detached queue lifecycle

Humans can use `trk queue start [--pause DURATION] [--no-gc]` to enable the
project queue and launch a detached supervisor with a `queue run --watch` child.
Pause defaults to `30s`; `--no-gc` disables that runner's automatic cleanup. Start
normally returns after watcher registration, but can succeed with only a live
supervisor during startup or retry; success does not guarantee a ready runner
or completed conditions. It adopts an existing live local supervisor or watcher
instead of launching a duplicate. Concurrent start/stop operations serialize
through `.trk/queue-control.lock`, held until the operation returns, including
supervisor-only startup. The runner starts a new session with null stdin and
appends stdout/stderr to `.trk/queue.log`; no spare terminal is required.
Adoption keeps that watcher's existing pause, cleanup options and output destination;
it cannot redirect an already running foreground watcher into the queue log or
add supervision to it.

`trk queue stop` disables waiting-queue intent and stops verified local watchers,
cancelling queue retries. The project supervisor stays alive if workers are enabled;
their admissions continue, but disabled waiting checks never run implicitly.
It reports remote runners rather than signaling remote PIDs; a remote watcher that
has observed enablement exits when it next observes disabled intent at a safe boundary.
Stop does not bypass the queue lock or stale-lock recovery. Start never authorizes
worker launches. Both lifecycle controls are human-only.

Manual one-shot runs remain available regardless of intent. A manually launched
watcher while the flag is off is **unmanaged** and continues running. Once it
observes enabled intent (including adoption by start), it becomes managed and
exits at a disabled boundary; idle polling can observe this without another pass.
The detached supervisor restarts unexpected child exits after 10 seconds, doubling
the delay for consecutive failures up to five minutes. Five minutes of stable
running resets the failure streak. Disabling queue intent stops queue restarts;
the supervisor exits only when no workers remain enabled. An active condition can
finish at the watcher's safe boundary.
Stop interrupts local work instead. Neither stop nor disable counts as a failure.
An enabled queue without a live runner or supervisor is **down**. By default,
recovery after a reboot or supervisor loss requires a human to run start again.

For opt-in recovery when opening a dashboard, use `trk dashboard --revive-queue`
(also supported with `--json` and `--wait-change`). Before reading the dashboard,
it revives an enabled queue only if no live runner or supervisor exists, local or
remote. It is human-only, never enables a disabled queue, and serializes with
start/stop and other revivals to avoid duplicate supervisors. A newly revived
runner uses the persisted pause and cleanup options from the last queue start.
Existing runners and pending supervisor retries
are left alone. Recovery runs once at dashboard startup, not on every refresh;
stop remains effective while the dashboard stays open. Ordinary dashboard reads
remain read-only. No launchd/systemd service is installed, so unattended boot-time
recovery still requires an external human-configured launcher.

`trk queue status [--json]` is read-only and available to all actors. It separates
persisted intent (`enabled`, `set_by`, `set_at`) from observed `status` and
nullable `runner` and `supervisor`, with `log_path` and nullable `last_failure`
for diagnostics. Supervisor identity contains `pid`, `host`, `started_at` and
`heartbeat_at`; it is shown only while live.
Status is `running` (enabled, live idle runner), `working` (a live runner owns the
condition pass, even if disabled), `restarting` (enabled, live supervisor, no runner),
`stopped` (disabled, no live runner), `down` (enabled, neither runner nor supervisor),
or `unmanaged` (disabled, live idle runner). Dashboards expose the same queue state.
The durable `last_failure` contains `at`, `message`, nullable `exit` and `signal`,
`consecutive_failures` and nullable `next_retry_at`. It survives replacement,
stop and disable; cancelling or completing a retry clears only its retry timestamp.
Runner identity and timing use the same nested runner snapshot as the dashboards;
intent alone does not prove liveness.
Start JSON also reports nullable `pid` (the child runner), nullable `supervisor_pid`,
`host`, `log_path`, `adopted` and `enabled`; adoption of a manual watcher has no
supervisor. `pid: null` with a non-null `supervisor_pid` means a live supervisor
without a ready runner, during startup or retry, not a failed start. A non-null
`pid` reports an observed live runner, not completed conditions. Re-read
`queue status --json`: a non-null `runner` distinguishes runner readiness from
supervisor-only `restarting`; `last_failure.next_retry_at` identifies a pending
retry. Until a runner is live, due conditions remain stalled with no ETA.
Stop reports `enabled: false`, `stopped`, remote runners and the outcome.

`trk queue log [-n N|--lines N] [-f|--follow]` shows the last 20 lines by default,
optionally following new output. The log is truncated in place when over 1 MiB
at start, watch-pass boundaries, idle polls and heartbeats. Output can temporarily
exceed that threshold between checks. Re-exec preserves runner identity and the open log's inode and
redirection. Queue logs and control files are local, Git-excluded runtime state.

### Inspecting the schedule

`trk queue schedule` reads the same runner, executable-wait phases and ETA estimates
as the dashboards. It executes no gates, shell conditions or cleanup and does not
acquire the queue lock, so it can be used while another process runs the queue.
Manual waits are excluded; named gates do not need a shell condition to appear.

Pretty output shows the runner's PID and host, busy/idle status, next pass and
pause, followed by Running (with elapsed time), Queued (one-based position and
estimated start), Scheduled (future `next_run_at` and estimated start), and
Stalled (due conditions with no runner). Queued conditions follow their shared
queue positions; scheduled conditions sort by `next_run_at`, then issue ID;
stalled conditions retain queue priority order. Without a live runner, the runner
is absent and due conditions are stalled; future conditions remain scheduled,
but have no ETA.

`trk queue schedule --json` returns the normal envelope with
`data: {at, runner, running, queued, scheduled, stalled}`. `at` is the RFC 3339
snapshot timestamp; `runner` is the dashboard runner object or null; `running`
is one condition object or null; the other groups are arrays. Each condition
contains `issue`, `title`, the flattened kind-specific waiting fields (not a nested
`waiting` object), and `elapsed_ms`. Named gates retain gate identity and evidence;
only legacy shell entries carry a shell command. Elapsed milliseconds are an integer
only for the running check and null otherwise. See the [JSON reference](json.md#queue-schedule)
for the complete field contract.

This is a schedule, not an execution preview: plain `trk queue run --dry-run`
previews only conditions due for that pass, plus eligible cleanup; schedule also
includes future conditions and the current execution. Its ETAs use the shared
median-duration estimates described below, not reservations or timeout-based
duration promises. Queue changes and long-running conditions can move them.

### Watcher presence

`trk queue run --watch` registers its PID, host, physical `started_at` and
`heartbeat_at` independently of the per-pass queue lock. Its heartbeat refreshes
every five seconds, including between passes and during long conditions or cleanup.
Normal exit and handled signals remove only that watcher's registration. Re-exec
keeps the same PID and registration without an unregister/register gap, preserving
the start time when local process identity can be established.

`trk dashboard --json` reports `queue_runner: null` when no live watcher or
locally verified one-shot runner is present; otherwise it contains
`pid`, `host`, `started_at`, `heartbeat_at` and
`busy`, plus nullable `pause_seconds`, `last_pass_started_at`,
`last_pass_finished_at`, `next_pass_at`, `current_issue_id`, `current_started_at`
and `timeout_seconds`. Both dashboards use this snapshot: an idle watcher remains
“on”; `busy` means the queue lock is held, including by another watcher, a one-shot
condition, resume or cleanup. The terminal queue status line shows the running issue,
next pass, pause and PID, followed by queued conditions in order with approximate
ETAs as space permits. Herdr's Upcoming queue shows the same schedule.
`--watch --dry-run` still advertises its presence, but previews conditions and cleanup.

Waiting rows and details in `trk list`, `trk show` and the dashboards distinguish
`running 12s`, `queued #2 · ~40s`, a future check and `due · no runner`.
A gate or legacy shell wait's due time is its earliest eligibility, not a promise
that it starts then: checks run serially and a watcher may be paused between passes.
Manual waits have no queue phase, position, ETA or running timestamp.

The waiting JSON adds nullable `phase` (`scheduled`, `queued`, `running` or
`stalled`), `queue_position` (1-based, queued conditions only), `eta_at`, `started_at`
(running conditions only) and `estimated_duration_ms`; the existing `due` flag is
unchanged. ETAs are approximate: each issue uses the median duration of its
retained condition runs, or 30 seconds with no history. Estimates account for the
remaining expected duration of a running condition, the next pass, each condition's
due time and preceding eligible conditions. A condition that takes longer than its estimate
can push the queue back; the timeout is not the predicted duration.

One-shot `trk queue run` never registers as a watcher, but a locally verified
one-shot runner exposes its current condition and queued estimates while it runs.
Without a live watcher, no automatic next pass is promised after it finishes.
Humans can use `trk queue start` for detached execution, or keep a foreground
`trk queue run --watch` attached to a terminal.

A registration expires after 30 seconds without a heartbeat. On a known local
host, a definitely dead or reused PID is filtered immediately on the next snapshot;
unknown process identity is retained only until heartbeat expiry. Remote or unknown
hosts rely on that same 30-second bound. These probes and timestamps use physical
time, not `TRK_NOW`. Expired rows can remain in the store but are never reported as
live; a paused process can resume heartbeats without losing its registration.
Dashboard refresh cadence adds its normal display delay.

Multiple watchers on one project are allowed. Each registers, refreshes and removes
only its own presence; the unchanged queue lock permits just one pass at a time,
and a competing pass reports busy. The snapshot selects the live lock-owning
watcher when present, otherwise the oldest live watcher (host then PID break ties).
Watcher expiry never releases or bypasses queue ownership: stale-lock recovery and
`trk queue unlock` retain their separate safety rules.

### Overdue conditions

A waiting condition moves to **Needs you** when it remains due without running:

- **No live runner:** more than **60 seconds** past `next_run_at`. This grace
  avoids flagging a newly created wait while a watcher is starting.
- **Idle runner:** more than **twice its watcher pause** past `next_run_at`
  (60 seconds with the default 30-second pause). An unreported pause uses 30
  seconds; a reported pause is bounded below at one second. This tolerates a
  normal watcher pause and one missed pass.

The reason includes elapsed due time in seconds and whether the runner is absent
or idle. Missing due timestamps, which mean immediately eligible, age from the
issue's `updated_at`. Completing an empty pass does not reset the due age.
Scheduled and currently running conditions are not overdue. A held queue lock
also suppresses overdue attention: conditions legitimately wait behind serialized
work, including a running condition within `[queue] timeout`, cleanup or resume.
This signal detects absent/idle runners, not timeout overruns by a busy runner.

The dashboard snapshot adds the reason to the issue's `attention` list and counts
the issue under attention. The terminal dashboard and Herdr consume this same
signal; Herdr announces newly attentive issues and includes them in its Dock badge.
The condition, due timestamp and queue phase are unchanged; the warning clears
when execution starts or the condition is rescheduled.

### Human-authorized resume

A human can continue the original live waiting session, with or without a condition:

```sh
trk resume orch-4kq --message "Use SQLite; continue the implementation" --json
```

The `--message` value is required and must contain non-whitespace text. Resume restores the latest waiting
session's actor, worktree, host, agent and terminal in a fresh claim with a new lease **before**
sending the message. It never launches a replacement.
Human resume neither consumes nor resets the automatic `wake_count` or `[queue] max_wakes`
budget. The timeline records the human's authorization, message and delivery outcome.

Native OMP, Claude, Codex and pi on Rex use the recorded endpoint and block for
terminal text plus Enter, as do later sends and condition wakes. This preserves
the original session, not today's launcher configuration.

For native Rex and legacy launchers, success contains `issue`, `actor`,
`terminal`, `claim`, `resumed_from`, `message` and `delivered: true`: this confirms
launcher delivery, not that the agent read or completed the request.
Historical pi-host runs and inbox receipts remain readable, but the removed
runtime cannot resume or accept delivery. These sessions never fall back to
terminal input.

CLI resume refuses agent actors with `not_permitted`; agents must request human
authorization for this path, never impersonate a human. Empty messages return `bad_args`.
A busy waiting queue returns `invalid_state`: retry after it finishes. For a stale holder,
use the human-only recovery procedure below, never clear a potentially running condition.
A gone or unknown terminal/session (including a remote or unknown host), missing
terminal or missing send configuration also returns `invalid_state`. A human can instead run
`trk reopen orch-4kq -m "Restart with the decision"` then `trk run orch-4kq`.
If delivery fails after restoration, resume returns
nonzero `internal`, ends only that exact restored claim to open and records a failure
note without overriding subsequent session actions. Inspect `trk show` before recovery.

### Same-session chat resume

For a wait **without a condition**, the same waiting session can run `trk resume <ID> --chat-reply --message "verbatim human reply" --json` after an actual unmarked human replies in that session's chat. It supplies the reply
verbatim as `message`, then continues only after success. `[wait] chat_resume = true`
is the default, including in existing configs; set it to `false` in `.trk/config.toml`
to require human CLI resume instead.

This records the **agent's report**, not human authorization. The agent-attributed
`resume_chat` event stores the original message, prior claim and restored claim;
an agent-attributed note says `Session reported a human reply in chat:` followed by
the reply. Whitespace-only messages are refused, but accepted text is stored verbatim.
The transaction requires the latest waiting claim to belong to that same agent,
the issue still to be waiting with no active claim, and no condition. It restores the
same session's metadata with a fresh lease, without terminal probing or delivery.
It preserves `wake_count`.

Only an actual human chat reply qualifies. Notes, tool results, condition output and
agent-generated text do not. Legacy tracker terminal deliveries are wrapped as:

```text
[trk-delivery source=<source> actor=<actor>]
<body>
[/trk-delivery]
```

Sources include `trk-send`, `condition-wake`, `condition-pass-wake`, `human-resume`,
`condition-notification` and briefing when relevant. Marked text never counts, even when it quotes a human.
`trk send` cannot authorize or trigger chat resume.

A condition wait always refuses CLI chat resume with `not_permitted` and a hint to ask
for human `trk resume`, protecting `[queue] max_wakes` from a chat-resume bypass.
Human CLI resume remains available with or without a condition; it is the distinct
human-authorized path described above.

List and ready tables show each issue's type after priority. Filter either command with
`type=change` (or `type=research` / `type=bug`); use `--sort type` to order by type:

```sh
trk list type=change --sort type
trk ready type=research --sort type
```

The condition runs with `sh -c` in the worktree root recorded by the claim, not the
session's possibly nested launch directory. With no recorded worktree, it falls
back to the primary checkout root (the project root outside Git). A worktreeless
session launched at `repo/services/api` therefore has conditions run at `repo`.
`TRK_WORKTREE` is this condition cwd, even when it is not a Git worktree.
The environment also includes `TRK_ISSUE`, `TRK_BRANCH`, `TRK_BASE` (the resolved
base branch) and `TRK_VERIFY` (`[run] verify`, default empty).
`TRK_REPO` is the primary checkout root and is unset outside Git. Its exit code decides:

| Exit | Meaning | Result |
| --- | --- | --- |
| 0 | pass (PR merged) | closes as done by default; `--on-pass wake` restores the original eligible session for pending work, or reopens with a passed-condition/pending-work note |
| 75 | retry (CI pending, awaiting review, unresolved threads, approved but not merged, unknown mergeability) | stays waiting; condition runs again after `--every` (default `[queue] interval`, 5m) |
| anything else, or a timeout | error (base-branch conflict, failed head-commit CI, closed without merging, or query/authentication failure) | wake the original live session, otherwise reopen; record the command's output in a note |

The PR states above describe the example, not built-in PR handling. The agent opens
the PR and waits; trk closes the issue when it merges. The agent fixes reported
base-branch conflicts and failed head-commit CI unattended. Review threads and
merging belong to the human unless they ask the agent to handle them.
The condition names the conflicting base or prints failed jobs and their URLs. It
does not block on CI or review. Conditions must be non-interactive, non-blocking
(no `--watch`) and safe to repeat.

Configure `[run] verify` in `.trk/config.toml` as an opaque shell command, for example
`verify = "npm ci && npm test"`. It is also available to prompt templates as `{{ verify }}`.
The local recipe merges the current base into the issue worktree, aborts merge conflicts,
then runs the command there if nonempty. Any verification failure (including exit 75)
fails the condition and leaves the primary checkout untouched. Only the verified result is
fast-forwarded into the primary checkout after checking its branch. Empty verification
skips only the command. This local landing verification applies only when the issue type uses an issue
worktree and branch; a type opting out has no issue branch to merge or test. The PR recipe is unchanged.
Include dependency setup in the command if the worktree needs it. Verification uses the
whole condition's `[queue] timeout` (default 10m) and holds the serialized queue; choose a fast
subset or increase the timeout for slow suites.

A failed condition restores the original session's claim with a fresh lease when its terminal
is confirmed live on the claim's known local host, its pinned launcher provides `send`,
and its wake count is below `[queue] max_wakes`. 
The cap defaults to `5`; `0` disables waking.
Each restored claim increments the session's persistent count, even if sending fails.
Entering or updating `wait` preserves it. A fresh explicit claim (including `--force`)
resets it to zero; repeating a claim as its current claimant does not.
The session receives `wake N of M`, the output and a prompt to fix only what the
condition reported, then end the new turn, normally with the same `trk wait ID`. If the same failure keeps returning, it should `release` with the evidence
instead of repeating indefinitely. While waiting, it can still add notes and
receive requests from the human.
If the cap is reached, the issue reopens with a note saying `wake cap of M reached`
and retaining the condition output. A gone session or failed send also reopens the issue.
`trk show` displays a `wakes` line for a nonzero count while claimed or waiting;
issue JSON includes top-level `wake_count` only in those cases.
`trk queue run --json` distinguishes `woken` from `failed` (reopened); both include output.
trk interprets only the condition's exit code, not PRs or CI.

A passing condition with the default `on_pass: "close"` still best-effort sends an
informational message that the issue is closed. Exit 75 does not notify or restore a claim.

With the Herdr driver, a passing condition that closes the issue also best-effort prepends `[closed] `
to the current name of the owned issue tab in a shared project space, or of the
dedicated space containing the original waiting session's exact terminal. Shared
project-space names and other tabs are unchanged. The leading marker stays visible
even when a long title is truncated. User renames and embedded literal `[closed]`
text are preserved. An existing leading marker is not duplicated; old trailing
` [closed]` markers are moved to the front. This does not require a live agent or
successful notification; missing UI, tabs or spaces, uncertain ownership, or rename
failures never change the condition result. Failed and retrying conditions leave
titles unchanged.

`trk queue run` detects replacement of its executable, including same-version builds.
It finishes the active condition, records the outcome and stops its remaining process
group, then releases the queue lock and re-executes the installed binary with the
original arguments and environment. Replacement is checked before each queued
issue and while idle in `--watch`; no manual watcher restart is needed. Before
re-executing, it logs an executable-update notice and the binary path to stderr,
leaving JSON stdout unchanged. One-shot results survive the restart, and completed
conditions (including exit 75 with `--all` or an explicit ID) are not replayed within
that pass. Already-printed watch results
are not printed again. A temporarily missing executable is retried until it returns;
an exec failure reports an error without undoing recorded outcomes.

Three properties follow from that:

- **A waiting issue does not count as a done blocker.** Only closing as done satisfies
  that blocker. A dependent using `mode=all` needs every blocker done; with `mode=any`,
  another done blocker suffices even while this issue waits.
- **Conditions are a merge queue.** Only one `trk queue run` runs at a time and it runs conditions one after
  another, so two sessions never merge into the base branch at once.
- **Failures come back as work.** A failed condition wakes its live session to fix it; otherwise
  the issue reopens and the next session reads the output in the notes. A command that
  is missing or times out (`[queue] timeout`, 10m) fails rather than waiting forever.

`trk queue run` owns each condition's process group as well as the queue lock. On shell exit,
timeout, SIGINT, SIGTERM or SIGHUP, it stops remaining group members (SIGTERM, then
SIGKILL after two seconds) and reaps the shell before releasing ownership. Interrupting
the runner stops the pass/watch loop and leaves the interrupted issue waiting without
recording a partial result. Conditions must not detach from their process group.

After SIGKILL or a runner crash, a new runner reports busy while the previous runner
or any live member of its recorded group survives. Once both are gone, it recovers
automatically; zombie group members do not block recovery. A recycled PID is not a
runner: elapsed process time from `ps` must establish that it started after the lock's
`started_at`. Ambiguous/subsecond timing or failed probes retain ownership. Lock timestamps
use physical time, independently of the issue clock (`TRK_NOW`).
`trk whoami` shows `queue_running.pid`, `.host`, `.started_at` and `.pgid`.
A different/unknown host or unavailable process information prevents automatic takeover.

Queue cleanup makes three attempts with 100ms then 200ms backoff (in addition to
SQLite's busy timeout). If ownership still cannot be released, `--watch` exits
non-zero instead of advertising a healthy watcher that cannot run conditions. A later
pass can reclaim this process's own local lock only when no recorded condition group
survives; a surviving or uncertain group retains ownership and stops the watcher.

For a stale lock that cannot recover automatically (for example, after a hostname change),
a **human** can run `trk queue unlock`. First inspect the recorded holder and verify
on the owning host that both the runner and its condition group have stopped. Never unlock
while a condition can still run: unknown/remote hosts cannot be verified locally, so this
command trusts the human's inspection. It refuses a possibly live local runner or group,
and refuses agent actors with `not_permitted`; agents must ask the human, not impersonate one.
Unlock cannot be combined with an issue ID, `--all`, `--watch`, `--dry-run` or `--no-gc`.
It runs no conditions and performs no GC. It displays the cleared holder and records a global
`note` in `trk log`, attributed to the human, with `payload.queue_unlock` containing the
holder's PID, host, timestamp and process group. JSON returns `unlocked` and `holder`.
A changed holder is refused rather than clearing a new lock; an already unlocked queue
returns `unlocked: false` without an audit event. Retry the original condition, resume or GC
command after recovery.

A condition is written by an agent and runs later, unattended, as you. `trk show` always prints it in
full, and `trk queue run --dry-run` shows the queue before anything runs.


### Migration: inventory, drain, replace or hold

Existing conditionless waits become `kind: "manual"`; they do not acquire a
default gate, schedule or executor. Existing shell waits remain visibly
`kind: "legacy_shell"` with their original command, cadence, cwd and continuation
policy. No command-text matching, automatic conversion or migration-time execution
occurs. Installing a bundle or changing its defaults does not rewrite accepted waits.

1. **Inventory without execution.** Inspect each accepted command, pending work,
   original session, landing obligation and last result:

   ```sh
   trk list state=waiting --json
   trk queue --json
   trk queue schedule --json
   trk show orch-4kq --json
   trk log orch-4kq --json
   ```

   Filter inventory JSON by `.waiting.kind == "legacy_shell"` rather than guessing
   from a missing gate name. `trk queue run --dry-run --no-gc` previews due work
   without execution, but read-only inventory also includes future waits.
2. **Drain only reviewed commands.** If the original shell command is still wanted
   and safe to repeat, explicitly run `trk queue run orch-4kq --json`. This really
   executes that shell command and applies its original close/wake policy; it is
   not a migration preview. Pending leaves the legacy wait in place. An ordinary
   due queue pass or watcher can also execute it.
3. **Replace deliberately.** Discover eligible gates with
   `trk gates --issue orch-4kq --json`, then use the recovery path above to restore
   the original claimant or start a human-authorized replacement. Inspect the old
   evidence and finish any preparation before that claimant accepts
   `trk wait orch-4kq --gate NAME --param NAME=JSON --reason "Remaining work" --json`
   with the discovered inputs. Replacement allocates a new wait identity and
   retains the old evidence; it does not translate or execute the old shell text.
4. **Hold when no safe replacement is ready.** After the current queue execution
   finishes, a human can replace a waiting entry with
   `trk wait orch-4kq --reason "Review legacy command and choose a gate" --json`.
   This is a new manual wait: no `--condition`, `--gate`, `--every` or `--on-pass`.
   It preserves history and prevents automatic checks without reopening work for
   workers. A waiting agent cannot perform this replacement without a restored claim.

For a project-wide maintenance window, a human may first run `trk queue stop` and
inspect `trk queue status --json`. This stops verified local waiting watchers,
not workers; it reports remote runners rather than stopping their processes.
Stop remaining watchers on their owning hosts too; do not race replacement
against a live shell execution. `trk queue start` is an explicit human decision to resume
automatic execution of all due waits, including any remaining legacy commands.

Retired waiting-command spellings have no aliases; use `trk queue run`,
`trk queue unlock` and `trk wait --condition` (`-c`) for the compatibility path.
See the [changelog](https://github.com/rodrigosetti/trk/blob/main/CHANGELOG.md)
for earlier command migrations.
