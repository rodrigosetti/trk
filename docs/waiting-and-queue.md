## Waiting and the waiting queue

Use `trk wait ID --gate NAME --param NAME=JSON --reason TEXT` for an eligible
named gate, or `trk wait ID --reason TEXT` for a manual decision. `trk queue`
defaults to `list`; `queue run` executes due checks, and human-only `queue start`
starts automatic checks on the local server.

One queue serves the entire installation (`~/.trk` unless `TRK_HOME` selects
another). Configure `[queue]` and `[wait]` only in `TRK_HOME/config.toml`.
Independent gates can run together, including local landings in different
repositories. Starting the queue inside Git
does not select a repository, restrict the queue or enable workers.

`trk gates --issue ID` and `trk wait ID` use the issue's stored association,
not a `--repo` override. Selecting a repository at filing automatically trusts
the primary checkout's optional `.trk/config.toml`, including executable gate
and verification settings. Review those before selecting a checkout; there is
no registration or trust prompt. Independent work ignores checkout settings.
Manual waits, timers and blocker prerequisites on such issues require no Git checkout.

Each gated wait records its issue, originating claim when present, workspace,
gate, inputs and schedule. Associated waits retain the checkout identity.
Standard landing receipts bind both repository ID and Git common directory.
Changing base or verification settings does not retarget an accepted landing.
A replaced checkout, revoked handler or changed managed launcher cannot redirect
execution or wake delivery to another repository.

A reason-only request accepts an explicit `manual` wait: it has no executing
handler, due time or result. `queue run --all` excludes it, and an explicit queue
ID cannot execute it. Manual requests reject `--every` and explicit `--on-pass`
options, including `close`, without releasing the claim. Raw shell waits are not
supported; executable waits must select an eligible named gate.

In [JSON](json.md), each accepted wait has a stable `wait_id`, lifecycle revision,
acceptance time, original claim and `pending_work`. Replacing a wait allocates a
new identity. Restored claims expose their immediate human/chat or exact-result
cause; durable evidence remains readable after restart without rerunning a check.

### Blocking on another issue

Use `observe` when an existing session needs to block until another issue in
the same installation finishes successfully, without model polling or a shell
watcher. The issues can be in different checkouts or have no repository:

```sh
trk observe 04kq7 --timeout 20m --json
# An unmanaged caller may identify its own issue explicitly:
trk observe 04kq7 --timeout 20m --observer 7abx4 --json
```

`--timeout` is required: a positive integer with unit `ms`, `s`, `m`, `h`, `d`
or `w` (not bare seconds). Both issue arguments require complete, case-sensitive
IDs. Keep any prefix and leading zeroes; do not pass `#`, a path or an old ID.
`:` qualification is rejected. The installation's canonical database path
and file identity are pinned; removal or replacement is
an error, not permission to follow a different tracker.

This is a read-only, blocking CLI operation, not a durable wait or a new gate.
It samples current state and lifecycle revision together about every 50 ms.
The first sample always checks the target and observer, even if service startup
uses the entire timeout. An already-closed `done` target succeeds immediately.
Open, claimed and waiting targets use only the remaining time. Observation
does not execute a handler, need a queue runner,
change either issue's lifecycle, release or renew a claim, or register a
persistent observation/dependency edge. Use `--blocked-by` for durable readiness
constraints, a manual `wait` for a human decision, or a named-gate `wait` for a
durable checked condition and its authorized continuation.

Success exits 0 with JSON `data` containing `issue`, `tracker` (the canonical
database path), `revision`, `close_reason: "done"` and `observed_at`. Check the
exit status before using the result:

| Condition | Error / exit |
| --- | --- |
| Missing target or explicit observer | `not_found` / 3 |
| Missing/nonpositive/invalid timeout or qualified ID | `bad_args` / 2 |
| Explicit observer differs from the issue bound to inherited `TRK_RUN_ID`, or its pinned claim expires, ends or is replaced | `not_permitted` / 5 |
| Observer is the target, or an existing dependency path makes the observer block the target transitively | `cycle` / 4 |
| Target closed as abandoned | `invalid_state` / 4, error detail `outcome: "abandoned"` |
| Deadline expires | `invalid_state` / 4, error detail `outcome: "timeout"` |
| SIGINT, SIGTERM or SIGHUP | `invalid_state` / 4, error detail `outcome: "cancelled"` |
| Selected database disappears, is replaced or cannot be revalidated | `invalid_state` / 4, error detail `outcome: "tracker_changed"` |

Managed runs automatically supply their bound issue as observer; `--observer`
cannot override it. They require the original run's active claim and pin its claim
ID and authority generation throughout observation. Without a managed run, the
observer is optional and supplies only self/dependency context, not claim authority.
Cycle checks use existing dependency edges, not ephemeral observations. Duplicate
or concurrent observers are independent, timeout-bounded readers; simultaneous
mutual observations are not globally cycle-detected. They never register edges,
wake twice, restore claims or close observer work.

The operation works while the queue is offline, but does not survive its own
process exit or host restart. Start a new bounded observation after interruption;
there is no durable registration or missed-event replay. A reopen before the
successful sample leaves the target pending. A reopen after success makes the
returned revision historical evidence, not proof that the target is still done.
Observation never grants, restores or extends authority. Before continuing work,
run `trk whoami --compact --json` and `trk show OBSERVER --with runs,claims --json` and
verify your exact current claim and authority generation; stop if it expired,
ended or was replaced.

### Reading evidence and recovering work

`trk show ID` identifies the wait kind, selected gate, queue state and due time,
last check, outcome, summary, declared fact labels and approved links when
available. `trk show ID --json`, `trk queue --json` and `trk dashboard --json`
expose stored acceptance and evidence. The schedule and locks views omit
handler inputs and output. Manual waits have no due time or result.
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
trk whoami --compact --json
trk show 04kq7 --with notes,runs,claims --json
trk log 04kq7 --json
trk runs 04kq7 --json
```

Before continuing assigned work after **any** wake or resume, repeat the first
two commands in the actual execution environment. Check `home`, actor, run ID,
repository, workspace, active claim and current authority generation. Stop on a
mismatch. A successful send, recorded gate result or old claim is not authority.
Follow the current state, not an older successful wait:

| Current state | Recovery |
| --- | --- |
| Claimed by the restored original session | That claimant inspects the exact result, repairs the reported problem or finishes pending work, then accepts a new wait or closes when actually done. Other sessions must coordinate, not take over. |
| Claimed by a queue replacement | Inspect the new run ID, actor, briefing delivery and recorded evidence. The original session must stop. Do not start a second replacement for a missed briefing. |
| Waiting; original session can continue | A human runs `trk resume 04kq7 --message "Inspect the recorded result and continue" --json`. This restores the claim before delivery; it does not rerun the gate. |
| Waiting; original session is confirmed gone locally | A human can add `--start-if-gone` to resume and supply instructions for a fresh tracked session. Without that opt-in, resume does not start anything. |
| Waiting; original session cannot be verified | Inspect the recorded run and launcher. Do not treat unknown as gone. Once it is safe to restart, a human can explicitly reopen and run the issue. |
| Open after failed delivery, replacement launch failure or restored-lease expiry | A human can run `trk run 04kq7 --json` once any uncertain launch is resolved; do not use resume on an open issue. |
| Closed | Review the completion evidence; reopen only if work remains, then start a replacement. |

An agent that is waiting has no active claim and cannot resume itself, replace its
wait or reopen its own launched wait to bypass authorization. For any wait, the
original session can report a direct unmarked human reply with
`trk resume 04kq7 --chat-reply --message "verbatim human reply" --json`, unless
the installation opted out. Gate results, notes and tracker deliveries are not
human replies. Only a human may grant another successful pass-wake with
`trk resume 04kq7 --allow-pass-wake --message "Continue once more" --json`.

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
trk gates --issue 04kq7 --json
trk wait 04kq7 --gate gates.report --param 'report="build-42"' \
  --reason "Publish after the report is ready" --json
```

Each `--param NAME=JSON` supplies a JSON value, not shell text. Quote JSON strings
as above; integers are unquoted. Unknown, repeated, missing, out-of-range and
wrong-type inputs fail before releasing the claim. Parameters cannot override
trusted handler context or the recorded issue, workflow, repository and session.
`--param` requires a gate. Named waits require a nonblank reason and reject
`--force`. Prerequisite
gates always wake for pending work; `--on-pass close` cannot turn one into a
completion gate. Existing wake-route and same-session restoration rules still apply.

For example, add a report prerequisite to standard research. In the manifest
defining this override, import `std = "builtin:standard@1"` under `[imports]`
and keep the standard composition active. The route makes the new workflow
effective; a gate declaration alone does not. Use an issue launched under
this policy for the `gates.report` example above.

```toml
[routes.research]
agent = "std.agents.researcher"
workflow = "workflows.report_notes"

[workflows.report_notes]
extends = "std.workflows.notes"
gates = ["std.gates.timer", "gates.report"]

[gates.report]
description = "Observe the build report"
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
that directory as cwd. In the example, install `bin/report-gate` under
`TRK_HOME` for a user definition or under `<primary-root>/.trk` for a
repository definition. Built-in executables are materialized under
`TRK_HOME/checks/artifacts` and run from their pinned artifact directory.
No PATH search, shell interpolation,
inline-command fallback or gate-name-specific execution is used. Acceptance
records the canonical executable path, SHA-256 content identity, definition
fingerprint, validated inputs, separate trusted context and display schema.
Current configuration and executable identity are rechecked before and after
execution; changed or revoked handlers cannot supply a usable observation.

All handlers use the same `gate-v1` JSON stdin/stdout protocol. The request separates
literal `inputs`, trusted `context` and runner-owned `execution` metadata (issue,
wait/revision, attempt, start time, definition fingerprint, timeout and output limits).
Read `repository_id`, `repository` (Git common directory), `primary_worktree`,
`workspace`, `worktree`, `branch` and `base` from `context`, not from the
runner's cwd or shell variables. Repository and Git identities are null for
independent work; a session scratch path is not an issue worktree.
Ordinary trusted handlers receive the absolute `TRK_HOME` and inherit the
runner environment except Git checkout overrides, `TRK_ACTOR`, `TRK_RUN_ID`
and `TRK_AUTHORITY_GENERATION`. This is not a sandbox. Isolated scripts have
the separate environment boundary described below.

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

### Resume after blockers finish

For work that hasn't started, just add the dependency. It controls whether an
open issue is ready. If you're already working on `04kq7` and discover you need
`0r9wh`, use the same edge to pause **this session**:

```sh
trk dep add 0r9wh --blocks 04kq7 --json
trk gates --issue 04kq7 --json
trk wait 04kq7 --gate blockers-satisfied --reason "Need 0r9wh before continuing" --json
```

Unlike `release`, this requests continuation, not a fresh dispatch. Unlike
`observe`, it ends the claim without keeping a process blocked. A confirmed
worker session frees its slot so the blocker can run. The queue checks the
live predicate again before granting a wake, which needs worker capacity and
the normal wake allowance. Success never closes the issue or replaces landing.

The gate takes no parameters, `--every` or `--on-pass close`. It uses the
current incoming edges across the installation, including other repositories.
With `all`, every blocker must finish `done`; with `any`, one is enough.
No blockers (including after removal) also satisfies either mode. Abandonment
needs attention when it prevents success: any abandonment under `all`, or
all blockers abandoned under `any`. Otherwise the gate stays pending.

`trk show 04kq7 --json` exposes the observation in `waiting.result`. Pending
has no next run. Closing or reopening a blocker, editing edges or changing
`--blocker-mode` updates the observation even while the queue is offline.
The queue recovers on restart; it doesn't poll the graph. A new blocker or a
reopen can invalidate an undelivered success before the claim is restored.

### Timer prerequisites

The standard `timer` gate is optional for repository changes, notes and service
operations. It resumes stated pending work; elapsed time never completes an issue
or replaces its required landing gate.

```sh
trk wait 04kq7 --gate timer --param 'after="20m"' \
  --reason "Inspect report after cooldown" --json
# Alternatively, use --param 'at="2026-12-06T14:00:00Z"'.
```

Supply exactly one positive fixed duration (`ms`, `s`, `m`, `h`, `d`, `w`) or
RFC3339 instant with a known explicit offset. Invalid dates, missing/unknown
offsets, leap seconds, unsupported precision and overflow fail with the claim
intact. Absolute instants normalize to UTC; past instants are immediately due.
The relative delay binds once to a durable deadline. The queue schedules that
deadline without a sleeping handler; explicit-ID and `--all` early checks remain
pending at the same deadline, and a restarted overdue queue wakes the original
eligible session or follows the [replacement rules](#gate-execution-and-restoration).
This timer behavior does not permit unscheduled isolated production-script
retries. `--every` and `--on-pass close` are rejected.

One successful pass-wake is allowed across all gates for an original session
and its automatic replacements.
Changing the deadline, gate or wait reason does not reset it. To request another,
enter a manual decision wait; only a human can explicitly grant one further wake:

```sh
trk resume 04kq7 --allow-pass-wake --message "Inspect the report once more" --json
```

That authorization is recorded separately for the original session and consumed
atomically by its next successful pass-wake restoration. It is not granted to a
replacement. Ordinary resume and chat-report resume do not replenish the
allowance; pending observations and failure wakes do not consume it. Delivery
failure or restored-lease expiry reopens pending work, not completion.

### Opt-in isolated production observations

`std.gates.production-check` is exported but absent from every default workflow.
It is a prerequisite: success requests a wake to finish the recorded pending
work, never completes the issue. Importing it grants no execution authority.
An operator must separately provision a disposable isolated executor and an
authenticated observation broker, then explicitly bind both the gate and its
executor in the **selected root manifest**:

- For an issue with a primary checkout override, only that checkout's
  `.trk/config.toml` can supply the grant and profile. They are not inherited
  from user settings.
- For independent work or a checkout without an override, the root is
  `TRK_HOME/config.toml`. A grant here can therefore affect multiple contexts.

Imported manifests never supply these grants. The example assumes the standard
composition is active and this root imports `std = "builtin:standard@1"` under
`[imports]`. Supply the real operator-provisioned path and image digest.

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
trk wait 0p5h8 --gate production-check --script-file health-check.sh \
  --reason "Inspect the healthy snapshot and record rollout findings" --json
```

The file is read once, bounded to 16 KiB of UTF-8, and stored as immutable content
plus SHA-256. Do not put secrets in submissions: immutable scripts are retained
in issue history. A subsequent path edit cannot change the accepted script.
`--script-file` supplies the unique required script parameter; another submission,
manual waiting and `--on-pass close` are rejected.

The same boundary applies to any custom gate declaring a script parameter:
one required script, prerequisite purpose and exactly `script:observe` permission.
The operator binding resolves gate and workflow identities, not display names.
Acceptance pins the executable transport, policy, limits and definition. Missing,
disabled or incomplete isolation/target/read authority fails before claim release;
later policy or executable changes cause a runner error. No local execution fallback
exists. Attempts run for at most 30 seconds or the lower installation/gate timeout,
with 16 KiB stdout/stderr bounds and a 2 KiB summary limit.

#### Operator transport protocol

The fixed pinned transport receives one bounded JSON object on stdin:
`protocol = "script-executor-v1"`, `script = {content, sha256}`,
`context = {context, profile}`, and runner-owned `execution` metadata including
`wait_id`, `revision`, `attempt_id`, `recovery`, wall/output limits and definition
fingerprint. The profile contains the operator-bound target, audience, scopes,
image digest, audit identity, isolation attestation and resource ceilings, not argv
or host workspace paths. The transport and pinned result handler receive no
inherited tracker, home or credential environment; only `PATH=/usr/bin:/bin`.
This host-side restriction does not itself create guest isolation. The operator
must enforce that boundary and obtain authenticated context without handing
credentials to the guest.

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

### GitHub Enterprise PR delivery

The standard `pr-merged` gate supports GitHub.com, Enterprise Cloud tenants on
`SUBDOMAIN.ghe.com`, and GitHub Enterprise Server **3.13 or later**. This is the
qualified schema floor, not a claim that older servers are incompatible or that
GitHub still maintains every version above the floor. Earlier versions are
unqualified. Use a maintained GHES release in production.

Configure the trusted gate's `display.link_hosts`, extend the GitHub landing and
bind it to the selected workflow using the
[complete configuration example](config-schema-2.md#github-host-configuration).
The default allows only `github.com`. The configured hostname must match the
primary `origin` fetch URL and issue worktree `origin` push URL. Configure
exactly one effective URL in each direction. Check with `git remote get-url
--all origin` and `git remote get-url --push --all origin` in the respective
checkouts. Same-host forks are supported for observation via origin's push
URL, not for adoption. Acceptance binds the host and repositories
before any authenticated provider call, and
displayed PR links are restricted to that accepted host. `GH_HOST` and gate
parameters cannot redirect it. PR number remains the only input; this is
read-only observation, not approval, merge, review submission, thread resolution
or CI-rerun authority.

Both `wait --dry-run` and actual submission make an authenticated read with
`gh api graphql` before accepting a PR. Missing credentials, unavailable data,
a closed unmerged PR or a different repository, branch or base leave the claim
intact. `PR_SOURCE_MISMATCH` identifies the expected and observed source.
To continue a different branch, finish the current session and have a human
[adopt the work](sessions.md#continue-an-existing-branch-or-pull-request)
before launching again. For an adopted PR, omit `--param pr=...`; if supplied,
it must name that exact PR. A managed launch and fresh verification are still
required. This read is not a merge observation or a completion receipt.

#### PR completion policy and existing waits

**Default change:** newly selected standard gates use `pr_level` completion,
including repositories with no local override. This trusts the human merge decision
for the bound PR, not continuity of the accepted revision. A rebase or force-push
can remove the intended fix; merging that revision still completes the issue.
Green CI cannot establish that the fix remains. The gate grants no approval,
merge, force-push or thread-resolution permission.

Before upgrading, repositories requiring the previous revision-continuity guarantee
must plan to select `completion_policy = "strict_ancestry"` on their derived
standard gate and bind its landing. Apply that configuration with the updated
binary before launching sessions or accepting waits under the new contract;
the old binary does not support the key. See the
[configuration example](config-schema-2.md#pr-completion-policy).
Strict mode accepts an identical or descendant head; an unrelated rewritten head
requires attention even after merge. Its diagnostic identifies both commits and
the recovery path. An ancestry-preserving revert can still remove the fix.

Both modes retain the accepted provider, exact PR, source repository/branch and
destination repository/base checks, authenticated merged state, merge commit and
time, and attempt-bound receipts. An open PR stays pending; a closed unmerged PR
cannot complete. PR-level acceptance uses GitHub's retained head identity and
does not require the deleted source branch locally. Durable results expose the
accepted and final commits, change flag and selected policy; successful rewrites
include a visible changed-head note.

Configuration inheritance is not an accepted execution contract. Editing config
does not modify an existing wait's pinned handler, policy or identities. Live
managed sessions retain their recorded workflow/landing/gate selection; a changed
contract can disable discovery for that session rather than silently rebind it.
Old accepted waits retain their recorded policy. A changed or revoked definition
can prevent execution rather than approving a merge under a different policy.

To adopt a different policy explicitly, inspect `trk show ID --with runs,claims
--json` and stored results first. A human can replace a waiting issue's contract
with `trk wait ID --gate NAME --param pr=NUMBER --reason "Accept selected PR policy"
--json` only if the intended gate is eligible for that recorded session; replacement
allocates a new wait identity. A waiting agent cannot replace its own wait.
Alternatively the human runs `trk resume ID --message "Review and resubmit under
the selected policy" --json`; the original agent must verify its restored claim
before resubmitting. If the changed contract is not eligible for that live
session, finish/release its handoff and explicitly launch a new session selecting
current policy; do not bypass the recorded contract or claim requirements.
Stale results cannot complete the replacement wait. Existing wake budgets,
receipt validation and authority safeguards are unchanged.


A human must authenticate `gh` for the **OS user and environment that actually
run the queue**, not just an interactive developer account on another machine:

```sh
gh auth login --hostname github.enterprise.example
gh auth status --hostname github.enterprise.example
# For Enterprise Cloud, substitute the tenant's SUBDOMAIN.ghe.com.
```

Use a GitHub CLI version supporting the target platform. Ensure Python 3, `gh`,
host-specific credentials, trusted server TLS certificates and network access
are available to the local server. Its home/config directory and credential
store must be usable without an interactive unlock prompt. Provision only the
read access needed for the bound repository, commits, checks and review threads;
never put tokens in gate context, wait inputs, issue notes or commands recorded
in history. Follow the official
[`gh auth login`](https://cli.github.com/manual/gh_auth_login) and
[multiple-platform account guidance](https://docs.github.com/en/enterprise-cloud@latest/github-cli/github-cli/using-multiple-accounts).
Authentication succeeds independently of GraphQL compatibility; neither discovery
nor `gh auth status` proves the queries work.

#### Reproducing the GHES schema check

The schema check validates the five queries in `bundles/standard/bin/pr-merged`—
`RESOLVE_QUERY`, `PR_QUERY`, `THREAD_QUERY`, `COMMIT_QUERY` and `HISTORY_QUERY`—
against GitHub's versioned **GHES 3.13** public schema.
This covers PR identity/merge state, review-thread pagination, current-head
check rollups and accepted-head ancestry, including field/argument types,
variables and union fragments.

The schema is from the official `github/docs` repository at
[`c03ab141635cd1334ca0b59d51f2a92deeb19aac`](https://github.com/github/docs/blob/c03ab141635cd1334ca0b59d51f2a92deeb19aac/src/graphql/data/ghes-3.13/schema.docs-enterprise.graphql),
SHA-256 `372ab4c6849e8855b2d0898b0ab9abedda282be41cf4d0112e205186c74ed4b1`.
The [versioned schema documentation](https://docs.github.com/en/enterprise-server@3.13/graphql/overview/public-schema)
identifies that SDL; its retired public download URL is unavailable, so the check
uses the immutable official source revision instead.

```sh
uv --cache-dir target/ghes-schema/uv-cache run --no-project \
  --with graphql-core==3.2.7 python scripts/test_pr_merged_schema.py
# Offline, after downloading the pinned SDL:
uv --cache-dir target/ghes-schema/uv-cache run --no-project \
  --with graphql-core==3.2.7 python scripts/test_pr_merged_schema.py \
  --schema target/ghes-schema/3.13.graphql
```

The narrow script reads the shipped constants without importing the provider,
hash-checks the official SDL, and validates all four documents. Downloads and
dependency cache stay under ignored `target/`; no large fixture is committed.
Offline execution also requires the validator dependency already installed or
cached. This is static schema evidence, **not** a live GHES/GHE.com integration
trial: permissions, instance policy, network/TLS, runtime responses and future
schema changes still need target-instance qualification. No authenticated
Enterprise provider request was used as compatibility evidence.


### Landing and running the queue

Select the completion gate supplied by the issue's landing policy; do not
replace it with an inline merge or PR-polling command. Both standard completion
gates require a recorded, clean linked worktree on the issue branch in the
right repository. Finish and commit the change there first. A changed
verification policy since launch can block acceptance: restore the original
policy or arrange a new run, never substitute a different worktree or checkout.
Choose **one** wait below. Queue commands are separate operations.

```sh
trk gates --issue 04kq7 --json
# Local delivery:
trk wait 04kq7 --gate local-merged --reason "Land the verified revision" --json
# GitHub delivery instead (replace 12 with the actual PR):
trk wait 04kq7 --gate pr-merged --param pr=12 --reason "Deliver through PR 12" --json
# A human decision instead:
trk wait 04kq7 --reason "SQLite or Dolt?" --json

trk queue                     # list accepted waits
trk queue schedule --json     # read stored execution and schedule information
trk queue locks               # inspect resource holders and blocked gates
trk queue run                 # execute due gates within installation limits
trk queue run 04kq7           # select this gate; isolated retry schedules still apply
trk queue run --dry-run       # preview due gates and eligible cleanup
trk queue run --no-gc         # execute without automatic cleanup
trk queue status              # inspect queue intent and liveness
trk queue start               # human-only: enable automatic execution
trk queue stop                # human-only: disable automatic execution
trk queue unlock              # human-only: verified stale-lock recovery
```

The installation defaults are:

```toml
[queue]
concurrency = 8

[queue.pools]
build = 2
github = 4
production = 2
```

These positive limits apply to the server and manual runs, independently
of worker slots. Standard local landings use `build`, PR observations use
`github` and isolated production probes use `production`. They all count
against the total. One slot stays available for deadlines, except that a
single slot runs any eligible gate. Timers can use other free slots too.
Only the authenticated standard timer can use the reserved lane. Naming a
custom gate `timer` does not qualify it.

Each intake orders eligible waits by priority, then due instant and ID.
Newly due waits join behind existing contenders. The queue skips blocked
work without letting a later gate take a key an earlier one needs. An
exclusive gate drains running work before it starts. Waiting for a slot
or repository never starts a gate timeout or spends a retry or wake.
One-shot runs process their selection once; the server continues admitting
newly due work and refills each freed slot without waiting for a batch.

#### Gate locks and pools

Omit `locks` on a custom gate to run it alone. Use `locks = []` **only**
when overlapping unrelated handlers is safe. Each definition, even one
using `extends`, must opt in. The queue takes the whole set atomically;
order does not matter. These are exclusive locks for cooperating jobs within
one installation, not distributed locks or protection from outside writers.

| Lock | What it excludes |
| --- | --- |
| `global` | Every other gate, including timers and gates with `[]` |
| `repository` | That physical Git common directory, including its worktree and base locks |
| `worktree` | The bound issue Git worktree and a repository-wide holder, not sibling worktrees |
| `base` | The same bound base branch in that repository and a repository-wide holder |
| `resource:NAME` | The same literal resource across all checkouts and independent issues |

Git locks require the corresponding recorded identities. A directory alias
does not create a second identity. Every attempt still reserves its issue,
wait and associated session. Branch publication always reserves the repository,
even with `[]`. Broker permissions, receipt checks, maintenance and recovery
fences still apply. Never rely on a pool to protect a specific mutable target.

For example, add `deploy = 2` under `[queue.pools]` in `TRK_HOME/config.toml`.
Then add these fields to the trusted definitions in each participating project:

```toml
[gates.publish]
# Other gate fields omitted
locks = ["repository", "resource:production"]
pool = "deploy"

[gates.migrate]
# All applications using the same writable database must agree on this name.
locks = ["resource:orders_db"]
pool = "deploy"
```

Two publications to production cannot overlap, even from different repositories.
A migration may overlap a publication unless the publication also requests
`resource:orders_db`. Both consume one `deploy` slot each. Resource and pool
names are case-sensitive `[A-Za-z_][A-Za-z0-9_-]*`, in separate namespaces.
No paths, shell substitutions, templates or `--param` values choose keys.

`trk gates --issue ID` shows requirements and binding errors before acceptance.
`trk queue run ID --dry-run` shows the accepted keys and current capacities
without executing the gate. A policy or executable edit cannot release a lock
on an accepted wait; a revoked gate cannot run under its replacement. Old
custom waits remain exclusive. Lowering a limit leaves running jobs alone and
delays new admissions until usage falls below it. Keep a named pool configured
until its accepted waits have finished.

`local-merged` integrates the accepted base branch's current tip into the
accepted issue revision, runs the pinned verification in the issue worktree,
then guardedly fast-forwards the clean primary checkout on that base. Its
journal and receipt bind the delivered revision; interrupted publication is
reconciled rather than blindly repeated. Empty `[run] verify` skips verification,
not landing. A nonzero verification exit, including 75, needs attention.
The gate requires an actual issue branch/worktree. All landings sharing one
physical Git common directory serialize through verification and publication.
The next landing integrates the first publication. Other primary-checkout
writers must stay idle throughout landing; the
[publication contract](config-schema-2.md#gate-contracts-and-issue-discovery)
does not protect against noncooperating Git writers.

`pr-merged` observes the bound repository, base, head and PR. It does not merge a
PR or resolve review threads. Unknown CI or thread facts stay unknown, not
successful. Completion requires the bound merge evidence, not merely a green
check or a handler's assertion.

For pending work after a satisfied gate, select `--on-pass wake` where supported;
prerequisites always wake. Successful continuation is one-shot per original
session and its automatic replacements across gates, independent of
`[queue] max_wakes`. Only an explicit human `resume --allow-pass-wake` grants
another to the restored original session. Exhaustion never turns pending work
into completion.

Wake-on-pass admission rejects sessions with no statically routable wake target
(missing terminal, unknown/nonlocal host, or unavailable launcher/send configuration).
It does not probe live terminal availability at admission; a session can disappear
before the condition finishes.
Rejected admission leaves the active claim intact. For a **completion** gate
only, `--on-pass close` (the default) supports headless delivery: success
closes; failure reopens with evidence if no wake route is available.

Condition results and recorded executions carry a separate structured `wake` diagnostic:
`status`, human-readable `detail`, and nullable `next_action`. Missed wakes explain
the specific routing, liveness, budget or delivery problem rather than treating an
automation failure as a human decision. Diagnostic notes survive condition-history
retention; dashboards apply them only to the matching lifecycle revision.

For a pass-wake, the queue first tries the original session. Only confirmed
local absence can qualify for [automatic replacement](#gate-execution-and-restoration).
If neither route is available, delivery to a restored claim fails, or that
claim expires, trk reopens pending work with evidence. A delivery failure
does not trigger another launch. Until closed as done, this issue does not
satisfy a blocker edge. A dependent with `--blocker-mode any` may still be
ready through another done blocker.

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
Previewed paths are not colored.

`--watch` wakes for the earliest `next_run_at`, polling the store every 250ms
to notice new or changed waits. On an idle watcher, due conditions normally start
within about a second, including the immediately due first condition after `trk wait`.
New waits are also checked while gates run, subject to capacity and conflicts.
`--watch PAUSE` remains accepted (default `30s`, minimum `1s`): it bounds idle
sleep and sets the automatic cleanup cadence, rather than delaying due conditions.
Forced passes (`--all` or an explicit ID) and `--dry-run` repeat on that cadence,
not continuously. Selection flags do not bypass isolated script retry schedules
or authorize replay of completed observations.

A manual wait has no automatic continuation. The human can close it if nothing
remains or reopen it for a new session. For any wait, the human can use CLI resume
or [reply directly in the original waiting chat](#same-session-chat-resume).
An open issue needs a human-started tracked replacement (`trk run ID`), not
`trk resume`; a closed issue needs review and reopening only if work remains.
A different claimant requires coordination.

After each non-ID one-shot pass, `trk queue run` automatically cleans up all eligible
closed-as-done issues, including manual closes, under the same queue lock and safety
gates as `trk gc`. In watch mode it cleans up initially, then on its own `PAUSE` cadence;
early condition wakes do not trigger extra cleanup passes. Cleanup waits for
running gates to drain; an empty queue does not stop cleanup.
Abandoned issues are excluded. `[queue] gc = true` and `gc_grace = "1h"` are the defaults,
also when those keys are missing. The grace is a minimum age since closure, not a cleanup
deadline: cleanup waits for a later pass and may skip unsafe resources. `trk queue run ID`
never performs cleanup; `--no-gc` disables automatic cleanup for the whole run or watch session.
`--dry-run` previews cleanup without removals or cleanup notes. Cleanup errors are advisory
and do not change condition outcomes or exit status. JSON includes optional `data.gc` with
`dry_run`, manual-GC-shaped `issues`, and optional `errors` strings, omitted when there
are no eligible issues or errors. Pretty output shows one line per issue with removals;
skips and their reasons are shown once per issue per run, rather than on every watch pass.

### Server queue lifecycle

Humans can use `trk queue start [--pause DURATION] [--no-gc]` to enable the
installation queue on the local server, starting that server if necessary.
Each execution owns a separate process group. A slow gate does not hold up
compatible gates with capacity, HTTP requests or worker dispatch. A Tailscale dashboard uses the same
local scheduler, never a second one.
Pause defaults to `30s`; `--no-gc` disables that runner's automatic cleanup. Start
normally returns after watcher registration, but can succeed with only a live
supervisor during startup or retry; success does not guarantee a ready runner
or completed conditions. It adopts an existing live coordinator or watcher
instead of launching a duplicate. Lifecycle changes serialize, but stop does not
hold the control lock while it waits. Start refuses while a stop is still
draining. Scheduled progress goes to `$TRK_HOME/queue.log`;
no spare terminal is required.
Adoption keeps that watcher's existing pause, cleanup options and output destination;
it cannot redirect an already running foreground watcher into the queue log or
add supervision to it.

`trk queue stop` disables automatic admission and retries immediately and persists
that decision across restarts. It waits for active gates to finish and record
their results, including any landing already in progress. It does not process
the backlog or escalate on a timer. The terminal shows active gates and elapsed
time; `queue status` and the dashboard show `draining`. Use `trk queue stop --force`
from another terminal or **Force stop** in the dashboard to interrupt verified local
watchers. Enabled workers and existing sessions continue independently.
It reports remote runners rather than signaling remote PIDs; a remote watcher that
has observed enablement exits when it next observes disabled intent at a safe boundary.
Stop does not bypass the queue lock or stale-lock recovery. Both queue controls
are human-only and persist across restarts, independently of worker settings.

Manual one-shot runs remain available regardless of intent. Only humans can start
a foreground watcher. A watcher started with the flag off is **unmanaged**. Once it
observes enabled intent (including adoption by start), it becomes managed and
exits at a disabled boundary; idle polling can observe this without another pass.
The server restarts a failed queue loop after 10 seconds, doubling
the delay for consecutive failures up to five minutes. Five minutes of stable
running resets the failure streak. Disabling queue intent stops queue restarts;
worker scheduling continues independently. Neither graceful nor forced stop
counts as a queue failure.
An enabled queue without a live runner or supervisor is **down**.
`trk server stop` stops new automatic admissions and ordinary requests to this
instance. It closes dashboard streams and waits for admitted gates, worker
launches and requests to finish. It preserves enabled settings and running
sessions. The terminal shows active work and elapsed time; `trk server status`
still works during the drain. There is no automatic escalation. If you need to
interrupt server-owned gates, use `trk server stop --force`, either initially
or from a second terminal. It still waits for store work and admitted launches
to settle. It does not interrupt separate foreground watches or manual passes.
A launcher, gate, or session the server is waiting for cannot synchronously stop
that server; use another terminal. A queue or worker start already admitted when
the server drains can save enabled intent for the next server start without
dispatching any work in the draining instance.
This is not a maintenance mode. **Every local server start resumes enabled
automation**, including after an upgrade, crash or reboot. No boot service is
installed. `trk server start`, `trk server run` and opening the local web dashboard
start the scheduler. With automation enabled or a worker continuation queued,
even `list`, `ready`, `show`,
`whoami` or a dashboard snapshot can start it. **Due gates can merge changes,
wake sessions and run cleanup before you inspect the result.** To inspect a
stopped installation without starting it, use `trk server status --json`,
`trk queue status --json` or `trk worker list --json`.

The server uses the saved human operator, pause and cleanup policy and honors
pending retries. It does not grant control to the reader, replace a live local
or remote watcher or supervisor, or enable a stopped queue. A Tailscale listener
alone does not schedule. If checks stay down, inspect server status, the queue
log and any other owner. Never remove locks. `trk dashboard --revive-queue`
remains an optional human-only request to retry a down queue without changing
intent; it is not a restart step.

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
Start JSON also reports nullable `pid` (the runner), nullable `supervisor_pid`,
`host`, `log_path`, `adopted` and `enabled`. For automatic checks both PIDs
refer to the local server; adoption of a manual watcher has no
supervisor. `pid: null` with a non-null `supervisor_pid` means a live supervisor
without a ready runner, during startup or retry, not a failed start. A non-null
`pid` reports an observed live runner, not completed conditions. Re-read
`queue status --json`: a non-null `runner` distinguishes runner readiness from
supervisor-only `restarting`; `last_failure.next_retry_at` identifies a pending
retry. Until a runner is live, due conditions remain stalled with no ETA.
A start admitted before server shutdown can succeed with `deferred: true`,
`enabled: true`, `adopted: false`, and both PIDs null. This saves intent for the
next server start without starting or adopting a watch. For a deferred worker
start, `deferred: true` and `supervisor_pid: null` likewise report saved intent
without dispatch in the draining instance.
Stop reports `enabled: false`, `stopped`, remote runners and the outcome.

`trk queue log [-n N|--lines N] [-f|--follow]` shows the last 20 lines by default,
optionally following new output. The log is truncated in place when over 1 MiB
at start, watch-pass boundaries, idle polls and heartbeats. Output can temporarily
exceed that threshold between checks. Foreground watches can re-exec at safe
boundaries. For a compatible upgrade, restart the server once safe; do not
toggle the queue or workers to restore them.
Queue logs and control files live in the installation, not a checkout.

### Inspecting the schedule and locks

`trk queue status`, `trk queue schedule` and `trk queue locks` read the same
installation-wide scheduler state. They neither reserve keys nor execute
gates or cleanup, and do not change queue intent. Use `status` for runner
health and persisted intent, `schedule` for groups of gates and `locks` to
diagnose contention. Manual waits never enter the schedule.

In the paired dashboard, open **Queue** to see running, blocked and upcoming
gates across all repositories, even with board filters applied. The enabled
setting controls automatic checks; a one-shot pass can be working while
automation is disabled. Compare global, non-timer and named pool usage. A
gate can still be blocked by a lock when its pool has room.

Follow an issue or a linked lock holder to inspect the wait. Browser **Back**
returns to the queue; **Issues** keeps your board filters. Rows update when
locks or slots change. Elapsed time is not an ETA, and a deadline is the
earliest scheduled check, not a promised start. If disconnected, the last
snapshot stays visible until reconnection. Treat recovery warnings as
uncertain ownership, not free capacity. Read-only sessions can inspect
progress but cannot operate the queue or read the supervisor log.

```sh
trk queue status --json
trk queue locks --json
trk queue schedule --json
trk show 04kq7 --json
```

In all three queue responses, inspect `data.scheduler`:

- `global`, `non_timer` and each named `pools` entry give used and limit.
  `counts` separates running, queued, scheduled, stalled, blocked and recovery.
- `operations` identifies holders by issue and repository, including resume,
  send and cleanup operations. Look for the stage, elapsed and timeout
  milliseconds, pool and held keys. `recovery: true` means ownership is
  uncertain, not that the slot can safely be reused.
- `checks` lists gates with their next eligibility time (`next_run_at`).
  `admission` shows requested keys, pool, timer eligibility, current stage,
  due scan order and blockers. `order` starts at 1 and is **not** a serial
  position or start prediction. A later compatible gate can start first.

For example, if `waiting.admission` in `show` reports a `lock` blocker,
look up its `holders` issue IDs in `operations`, even across repositories.
The `global` lock requires exclusive access; `global_capacity` means the
slot limit is full instead. For `pool_capacity`, inspect the named pool;
`deadline_lane` keeps capacity for timers. A `fairness` blocker points to
earlier competing work, not necessarily an active holder. Without a live
runner, due gates stall; future gates remain scheduled. Do not clear locks
to bypass contention or unverified recovery.

`trk queue schedule --json` returns the normal envelope with
`data: {at, runner, scheduler, running, queued, scheduled, stalled}`. `at` is
the RFC 3339 snapshot timestamp; `runner` is the dashboard runner or null.
The four groups are arrays with issue, repository and wait IDs, gate, phase,
due flag, next run, start, elapsed and timeout milliseconds, and admission.
Scheduled gates sort by next run instant, then issue ID. Use `show` for
the full wait and evidence. `queue locks --json` returns only `at`, `runner`
and `scheduler`. See the [JSON reference](json.md#queue-schedule).

This is a schedule, not an execution preview: plain `trk queue run --dry-run`
previews only conditions due for that pass, plus eligible cleanup; schedule also
includes future conditions and all current executions.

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
`last_pass_finished_at`, `next_pass_at` and a `running` array with issue,
wait and start information. An idle watcher remains “on”; `busy` means
the queue lock is held, including by another watcher, a one-shot command,
resume or cleanup. Open **Queue** in the browser to inspect activity.
`--watch --dry-run` still advertises its presence, but previews conditions and cleanup.

Waiting rows and details in `trk list` and `trk show` distinguish
running, queued, future and stalled gates. A gate's due time is its earliest
eligibility, not a promise that it starts then.
Manual waits have no queue phase, position, ETA or running timestamp.

The waiting JSON adds nullable `phase` (`scheduled`, `queued`, `running` or
`stalled`), `queue_position`, `eta_at`, `started_at` and `estimated_duration_ms`.
Independent gates can overtake blocked ones, so pending waits have no
serial position or predicted start. A running gate reports its actual start.
The existing `due` flag is unchanged.

One-shot `trk queue run` never registers as a watcher, but a locally verified
one-shot runner exposes its active gates while it runs.
Without a live watcher, no automatic next pass is promised after it finishes.
Humans can use `trk queue start` for automatic execution, or keep a foreground
`trk queue run --watch` attached to a terminal.

A registration expires after 30 seconds without a heartbeat. On a known local
host, a definitely dead or reused PID is filtered immediately on the next snapshot;
unknown process identity is retained only until heartbeat expiry. Remote or unknown
hosts rely on that same 30-second bound. These probes and timestamps use physical
time, not `TRK_NOW`. Expired rows can remain in the store but are never reported as
live; a paused process can resume heartbeats without losing its registration.
Dashboard refresh cadence adds its normal display delay.

Multiple foreground watchers can register in one installation. Each refreshes
and removes only its own presence; the queue lock permits just one pass at a time,
and a competing pass reports busy. The snapshot selects the live lock-owning
watcher when present, otherwise the oldest live watcher (host then PID break ties).
Watcher expiry never releases or bypasses queue ownership: stale-lock recovery and
`trk queue unlock` retain their separate safety rules.

### Overdue conditions

A waiting condition moves to **Needs you** when it remains due without running:

- **No live runner:** more than **60 seconds** past `next_run_at`. This grace
  avoids flagging a newly created wait while a watcher is starting.
- **Live runner:** more than **twice its watcher pause** past `next_run_at`
  (60 seconds with the default 30-second pause). An unreported pause uses 30
  seconds; a reported pause is bounded below at one second. This tolerates a
  normal watcher pause and one missed pass.

The reason includes elapsed due time in seconds. Missing due timestamps,
which mean immediately eligible, age from the
issue's `updated_at`. Completing an empty pass does not reset the due age.
Scheduled and currently running conditions are not overdue. Activity on
another wait does not hide an overdue gate. Review execution reservations
for contention; this warning is not a handler timeout.

The dashboard snapshot adds the reason to the issue's `attention` list and counts
the issue under attention. If your browser allows notifications, the paired
dashboard alerts when the issue newly enters **Needs you**.
The condition, due timestamp and queue phase are unchanged; the warning clears
when execution starts or the condition is rescheduled.

### Human-authorized resume

A human can continue a manual or gated wait by resuming the original live session:

```sh
trk resume 04kq7 --message "Use SQLite; continue the implementation" --json
```

Instructions are required and must contain non-whitespace text. By default,
resume only restores the original live session: it gives the original actor a fresh
claim and lease before sending the message. It does not rerun the gate. Restoring
the original session preserves the automatic wake budget; the timeline records
the human's authorization, message and delivery outcome.

Native OMP, Claude, Codex and pi on Rex use the recorded endpoint and block for
terminal text plus Enter, as do later sends and condition wakes. This preserves
the original session, not today's launcher configuration.

If you also want a fresh session when the original is confirmed gone on this
machine, explicitly opt in:

```sh
trk resume 04kq7 --message "Inspect the recorded result and continue" --start-if-gone --json
```

If the original is live, it still resumes normally. A replacement follows ordinary
launch rules and readiness checks, preserves existing issue work, starts a new
tracked run and includes the human's instructions in its initial briefing. The
handoff is recorded in issue history. `--allow-pass-wake` only grants a further
wake to the original session when it is restored. Chat resume never starts
a replacement. Automatic gate follow-up has a
[separate installation policy](#gate-execution-and-restoration).

JSON `data.outcome` is `resumed` for original-session restoration,
`replacement_started` for a newly launched run, or `queued` when waiting for
[worker capacity](#waiting-for-worker-capacity). For the original session,
`delivered: true` confirms launcher delivery, not that the agent read or completed
the request. In the [browser](sessions.md#from-the-browser), **Resume session**
authorizes only the original live session. Use the human CLI for an explicit
`--start-if-gone` decision after checking the recorded attempt.
Historical pi-host runs and inbox receipts remain readable, but the removed
runtime cannot resume or accept delivery. These sessions never fall back to
terminal input.

CLI resume refuses agent actors with `not_permitted`; agents must request human
authorization for this path, never impersonate a human. Empty messages return `bad_args`.
A busy waiting queue returns `invalid_state`: retry after it finishes. For a stale holder,
use the human-only recovery procedure below, never clear a potentially running condition.
Unknown liveness (including a remote or unknown host), missing terminal or launcher
configuration, an in-flight check and a failed send are not evidence that the
original session is gone. None starts a replacement. If delivery fails after
restoration, trk ends only that exact restored claim, opens pending work and records
the failure without overriding subsequent session actions.

If resume or replacement launch fails, inspect the error and
`trk show 04kq7 --with runs,claims --json` before recovery. A replacement that
fails after claiming the issue may leave it open or leave a launch pending.
If it is open with no pending launch, use ordinary `trk run`; if the launch is
pending, resolve it before trying another start. If the issue is still waiting and
resume is unavailable, a human can explicitly reopen and run it once it is safe
to start another session.

### Waiting for worker capacity

After startup is confirmed, a manual wait, timer or other gate frees the worker
slot and any installation slot without giving up the session. A new claim
does not confirm an uncertain launch. A same-session chat reply can reuse
the slot already held by that launch. Delivery and replacement decisions wait
for the launcher's actual address, never the proposed name. A replacement
requires fresh capacity. Gate checks, retries and closing without agent work
need no worker slot. Manual `trk run` sessions use neither limit.

When a worker-owned continuation cannot get both slots, human resume and
`--chat-reply` return `outcome: "queued"` and `delivered: false`. A gate
that needs follow-up or repair reports `result: "deferred"` and
`wake.status: "deferred"`. The issue stays waiting, without a claim.
Check `waiting.resumption` in `trk show ID --json` for `human`, `chat` or
`gate`, and `trk worker status NAME --json` for pending issue IDs. Do not
repeat the request, run the gate again or start another session.

If the original worker definition or its checkout is unavailable, restore it
in its original scope. The queued request remains pending and cannot use a
different worker. Interrupting a gate wake before claim restoration also
leaves the saved result pending for the next admission.

Queuing a continuation can start the local server without enabling a worker or
the queue. The server retains the request across restarts and admits eligible
resumptions ahead of fresh launches, even for paused workers. It uses the
recorded decision or gate result, not another gate execution. Queuing alone
does not spend a wake or grant permission to replace a session. After admission,
the original session gets a fresh claim and a message on its recorded route,
or an authorized replacement gets its briefing. On delivery, verify the exact
current run, claim and authority generation before working. A delayed chat
delivery is not another human reply.

### Same-session chat resume

For any wait, including a timer, prerequisite or `pr-merged`, a human can ask the
original waiting agent to continue directly in that chat. The agent reports the
unmarked reply verbatim with
`trk resume <ID> --chat-reply --message "verbatim human reply" --json`, then
verifies the restored claim and authority generation before working.
No separate human CLI command is required by default. A deprecated explicit
`[wait] chat_resume = false` still opts out; in that case the agent asks the human
to run `trk resume <ID> --message "<your decision>" --json` and repeats that
instruction if the human replies only in chat. See [setting migration](configuration.md#migration-waiting-settings).

This records the **agent's report**, not human authorization. The agent-attributed
`resume_chat` event stores the original message, prior claim and restored claim;
an agent-attributed note says `Session reported a human reply in chat:` followed by
the reply. Whitespace-only messages are refused, but accepted text is stored verbatim.
The transaction requires the original waiting actor/run, an unclaimed waiting
issue and no conflicting execution. Immediate restoration gives the session
a fresh claim and lease without terminal probing or delivery. If queued,
stop and wait for later delivery instead. Chat resume supersedes the old wait
without satisfying a gate, authorizing a merge or closing the issue. Late results
cannot affect resumed work, and a new wait can bind a revised branch head. Both
failure and successful-wake limits are preserved.

Only an actual human chat reply qualifies. Notes, tool results, condition output and
agent-generated text do not. Tracker terminal deliveries are wrapped as:

```text
[trk-delivery source=<source> actor=<actor>]
<body>
[/trk-delivery]
```

Sources include `trk-send`, `gate-wake`, `gate-pass-wake`, `human-resume`,
`gate-notification`, `queue-gate-replacement` and `briefing` when relevant.
Marked text never counts, even when it quotes a human.
`trk send` cannot authorize or trigger chat resume.

Human CLI resume remains available for either wait kind. Only it can explicitly
grant another successful pass wake.

List and ready tables show each issue's type after priority. Filter either command with
`type=change` (or `type=research` / `type=bug`); use `--sort type` to order by type:

```sh
trk list type=change --sort type
trk ready type=research --sort type
```

### Gate execution and restoration

Handlers return structured `gate-v1` observations, not shell exit-code decisions.
`pending` preserves waiting and schedules another eligible observation;
`satisfied` applies the accepted continuation policy and completion evidence
requirements; `needs_attention` and runner errors return repair work.
A nonzero handler exit, including 75, is an execution error, not a retry signal.

The local landing gate alone runs the trusted `[run] verify` command in its
bound worktree. Include dependency setup if required. Empty verification skips
only verification; any failure prevents publication. Choose verification that
fits the gate timeout and is safe to repeat before publication.

The queue prefers the original confirmed-live local session and its pinned
send route. If the original tracked local session is confirmed gone,
`[queue] start_if_gone` (default `true`, including existing configs) lets the
queue start a replacement for repair or successful follow-up. `false` opens
the issue with evidence instead. Unknown or remote liveness, missing launcher
configuration, headless waits, and failed delivery do not qualify. Pending
gates, pass-to-close, manual waits, and dry runs never start a replacement.
This setting does not affect human or chat resume.

A replacement is a new run, not a redirection of the old session. It compiles
the issue's current catalog, must pass normal launch and readiness checks,
reuse the original issue branch/worktree when present, and respect the original
worker's scope and capacity plus any installation limit. A run using scratch
gets its own session directory. Its initial briefing identifies the queue,
exact result and pending work. Failure wakes are capped by `[queue] max_wakes`
(default `5`; `0` disables failure wakes). The cap check and increment are
atomic with claim restoration
or replacement reservation, before delivery or launch. Waiting and automatic
replacement preserve both wake budgets; success uses its separate allowance.

A full worker or installation defers the wake. If replacement admission is
refused rather than deferred, the queue reopens with evidence. If launch
is uncertain, inspect `trk show ID --with notes,runs,claims` and reconcile the
launcher before releasing the retained claim or starting another run. An
undelivered briefing does not undo a confirmed start.

Every result is bound to its accepted wait identity, revision and attempt.
Stale observations cannot mutate a replacement wait or claim. Restoration
records the immediate result as its cause before sending. If delivery fails,
compensation ends and reopens only that exact restored claim, never a later
claim or state transition. Evidence and pending work remain available without
the old terminal. Delivery means transport success, not acknowledgement or
completion. Pending observations do not notify or restore a claim.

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
It drains active gates, records their outcomes and stops remaining process
groups, then releases the queue lock and re-executes the installed binary with the
original arguments and environment. Replacement is checked before each queued
issue and while idle in `--watch`; no manual watcher restart is needed. Before
re-executing, it logs an executable-update notice and the binary path to stderr,
leaving JSON stdout unchanged. One-shot results survive the restart, and completed
checks (including pending results with `--all` or an explicit ID) are not replayed within
that pass. Already-printed watch results
are not printed again. A temporarily missing executable is retried until it returns;
an exec failure reports an error without undoing recorded outcomes.

Three operating rules follow:

- **Waiting is not done.** In the installation's single graph, a dependent with
  `--blocker-mode all` needs every blocker closed as done. With `--blocker-mode any`,
  another done blocker suffices even while this issue waits.
- **Only one coordinator admits gates at a time.** It serializes landings
  within a repository, not across repositories or with unrelated Git commands.
- **Failures come back as work.** A failed gate may wake a live session, start
  an eligible replacement or reopen the issue with evidence. A missing or
  timed-out command is a runner error. Gate timeouts are capped at acceptance
  by `[queue] timeout` (default `10m`).

`trk queue run` still admits one pass at a time. The watcher, local server and
one-shot command use the same durable execution reservations. Stopping the
server or disabling the queue does not grant permission to clear them.
`trk queue list --json` shows `lock` (pass admission) separately from
`executions` (`queue_executions` in `whoami`). Inspect the execution ID,
generation, issue, accepted wait and revision, phase, attempt, claim, resource
keys, start time, host, PID and birth, and active child group and birth.
A null pass lock alone does not mean the resources are free.

Each execution reserves its whole set at once. Gate, resume and cleanup
exclude conflicting work on the issue and recorded session, including plain
`send`. Unclassified handlers retain installation-wide exclusion. A landing
and repository cleanup use the physical Git common directory identity across
linked worktrees. A landing cannot be replaced, reopened or manually closed
under a publishing broker. The reservation lasts through the durable result.

On handler exit, timeout, SIGINT, SIGTERM or SIGHUP, it stops remaining group members
(SIGTERM, then SIGKILL after two seconds) and reaps the child before releasing
ownership. Interrupting the runner stops the pass/watch loop and leaves the
interrupted issue waiting without recording a partial result. Handlers must not
detach from their process group.

After SIGKILL or a runner crash, a new runner reports busy while the previous
runner or any live member of its recorded groups survives. Zombie group members
cannot execute effects. Local execution owners are identified by kernel birth,
not just PID. Older pass locks use physical elapsed time from `ps`. Unknown
hosts, uncertain identity and failed probes prevent automatic takeover.
Neither heartbeat expiry nor the issue clock (`TRK_NOW`) proves death.

- `reserved` before an attempt can be admitted again after proven owner loss.
  An interrupted journaled attempt is **not** a fresh attempt. A handler
  without recovery support reports an interruption rather than running again.
- `reconcile` holds the checkout for the same accepted landing, even between
  passes. Run that gate again (or let the enabled queue do so). Only the
  matching verified publication can produce a receipt. Unconfirmed publication
  needs inspection, not another merge or verification. A durable observation
  awaiting disposition is reused without invoking the handler.
- For `delivering`, `replacing` or `cleanup` after a crash, inspect
  `trk show ID --with notes,runs,claims`, the launcher and any surviving
  processes and resources. A send may already have reached the session even
  without a delivery receipt. Do **not** resend, start a second session, or
  assume acknowledgement. These uncertain effects require human inspection
  and unlock; unlocking does not replay or compensate them.

Queue cleanup makes three attempts with 100ms then 200ms backoff (in addition to
SQLite's busy timeout). If ownership still cannot be released, `--watch` exits
non-zero instead of advertising a healthy watcher that cannot run conditions. A later
pass can reclaim an abandoned legacy lock from its own PID only if no group
survives. A matching PID never authorizes taking a live execution reservation.

For a stale lock that cannot recover automatically (for example, after a hostname change),
a **human** can run `trk queue unlock`. First inspect the recorded holder and verify
on the owning host that both the runner and its condition group have stopped. Never unlock
while a condition can still run: unknown/remote hosts cannot be verified locally, so this
command trusts the human's inspection. It refuses a possibly live local runner or group,
and refuses agent actors with `not_permitted`; agents must ask the human, not impersonate one.
Unlock cannot be combined with an issue ID, `--all`, `--watch`, `--dry-run` or `--no-gc`.
It runs no conditions and performs no GC. It displays the cleared holder and records a global
`note` in `trk log`, attributed to the human, with `payload.queue_unlock` containing the
holder's PID, host, timestamp and process group. For execution reservations
it also records `execution_unlock` on the issue. JSON returns `unlocked`,
`holder` and the inspected `executions`. A changed holder or reservation is
refused. New execution records require local evidence of death, including the
child group; for a changed hostname restore access to the original host identity.
Unlock never discards the checkout fence for pending landing reconciliation.
An already unlocked queue returns `unlocked: false` without an audit event.

### Upgrade boundary

Only `manual` and `gated` accepted waits are supported. Old shell-wait evidence
is refused at the database upgrade boundary, not translated, relabelled manual
or executed. Back up the installation and follow the supported
[upgrade procedure](install-upgrade.md); do not edit database rows or clear
evidence to bypass the refusal.

Moving from historical project installations is a separate, human-operated
[offline import](install-upgrade.md#planning-an-offline-import). Reconcile
live sessions, executable waits and uncertain publications with the original
tools before cutover. Imported manual waits and receipts are history, not
restored claim authority or instructions to execute an old handler. Import
does not start the queue or workers.

Discover eligible gates for the issue before accepting a replacement through
the normal authorized lifecycle. If no safe gate represents the work, choose
a manual decision wait. Custom gates use the same typed catalog and execution
protocol as standard gates; there is no raw-command compatibility route.
