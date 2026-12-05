# First-class waiting gates — proposed contract

**Status: normative proposal for review, not shipped behavior.** This is the
trk-hky document-only deliverable, informed by trk-hyt and the alignment note on
trk-71k. MUST, MUST NOT and SHOULD specify a future implementation. New TOML fields,
CLI flags and JSON fields below are proposed; the current binary rejects them.
No runtime, standard bundle, database or existing behavior is changed by this file.
There is no dependency on fixing trk-71k, Rex, a terminal runtime or a new service.

## 1. Baseline, boundaries and vocabulary

Read alongside [the configuration design](CONFIG_MODEL_SPEC.md), but use the
implemented [schema-2 contract](docs/config-schema-2.md) for existing grammar and
identity, and [waiting and queue](docs/waiting-and-queue.md) for existing lifecycle,
runner ownership, exit codes, guarded resume and wake budgets. Current definitions:
[standard exports](bundles/standard/bundle.toml),
[workflows](bundles/standard/workflows.toml),
[landings](bundles/standard/landings.toml) and
[local binding](bundles/standard/local.toml).

There remains one project waiting runner, default serial execution, and the existing
open/claimed/waiting/closed issue lifecycle. An accepted wait is an explicit
discriminated union: `manual` or `gated`; a gated wait selects exactly one gate.
A gate is not a state, queue, workflow, agent or completion policy. Manual is a wait
kind, not a gate, handler, fifth export or configurable permission. No named queues,
gate chains, expression DSL, plugin service or implicit executable discovery are added.
An implementation MAY expose gate filters on the existing queue; filters MUST NOT
create independent merge lanes or circumvent its project lock.

Three distinct records MUST exist:

| Record | Identity and contents | Lifetime |
| --- | --- | --- |
| Gate definition | Trusted typed resource: description, input contract, handler, capabilities, defaults and origin | Reusable; importing does not activate it |
| Accepted wait (shared) | Unique `wait_id`, lifecycle `revision`, nonblank `pending_work` reason, acceptance time and original claim/session identity; selected workflow/landing obligations remain bound | Immutable acceptance snapshot; replacement of either kind creates a new ID |
| Manual wait payload | `kind = manual`; no gate-specific payload or execution state | Waits for explicit human action; never scheduled |
| Gated wait payload | `kind = gated`; selected definition fingerprint, validated inputs, trusted execution context, schedule and `on_pass` | Exactly one gate pinned at acceptance |
| Gate result | Unique `result_id`, exact gated `wait_id`, attempt ID, observed time, outcome and bounded evidence | Immutable observation; a gate-restored claim references this exact cause |

These are three record families; the accepted-wait rows describe its shared fields
and mutually exclusive variants. Human resume/reply events are separate lifecycle
events, not gate results. A missing gate is not the discriminator: `kind` is required.

`pending`, `satisfied` and `needs_attention` are **handler outcomes**, not issue
states. `closed`, `pass_woken`, `pass_reopened`, `retry`, `woken`, `failed` and
`skipped` describe **runner dispositions** (current close success is called
`passed`). A satisfied prerequisite does not mean the issue is complete. A runner,
transport or delivery failure is separately classified from the observed condition.
Pending work is saved independently of all of these, not inferred from a color,
exit status, terminal title or an ancestor's successful wait.

## 2. Typed resources, configuration and eligibility

Add `gates` as a typed resource kind, with `gates.NAME`, `alias.gates.NAME` and
`[exports.gates]` using the existing same-kind public export rules. Names use the
current schema-2 name grammar. References resolve in their defining bundle;
transitive imports remain private unless explicitly re-exported. Canonical manifest
identity, source spans, import/re-export hops and inheritance provenance are retained.
Built-ins retain embedded bundle version, binary identity and manifest identity;
filesystem resources retain canonical declaring-manifest identity. Never search
PATH, user directories, ancestors or issue worktrees for a similarly named gate.

Proposed resource fields:

| Resource | Added fields and rules |
| --- | --- |
| `gates.NAME` | `extends?` same-kind ref; required effective `description`, `parameters`, `handler`, `purpose`, `permissions`; optional `interval`, `timeout` |
| `workflows.NAME` | `gates` list of optional gate refs; omission inherits, explicit list replaces whole list; default empty |
| `landings.NAME` | `gate` single compatible branch-completion gate ref; required for gate-based branch delivery |

Executable `handler` contains `kind = "executable"`, fixed `argv`, required
`protocol = "exit-v1"` and optional trusted `context` (nonsecret JSON-compatible
data). Embedded handlers use `kind = "builtin"` and a fixed implementation name.
Context is minimized per handler and cannot replace runner-owned identity fields.
Permissions declare required authority; they do not themselves grant it.

`purpose` is `completion` or `prerequisite`. Parameters are a small typed map:
`integer` (with bounds), `string` (with byte limit), `duration`, `instant`, or
`script` (immutable submission); each declares `required` and a description.
Unknown/duplicate inputs, wrong types and violated constraints are errors. This
is gate input validation, not a change to issue types' named text creation fields.
Definition validators also enforce handler-specific constraints; e.g. timer's
exactly-one-of rule. Lists, maps, handler argv and permissions inherit or replace
whole fields, never merge privileges. Config/imports are trusted executable policy,
not a sandbox; editing them requires existing project authority.

Eligibility is the workflow's explicit optional list **plus** the single gate
contributed by its composition's compatible landing policy. Existing
`[bindings.landing]` keys remain workflow references, matched by defining workflow
identity, not issue type/route/display name. Imported gates are not automatically
available. A local derived workflow has a different identity and needs its own
landing binding. A composition cannot contribute two completion gates to one
workflow. Optional lists cannot smuggle in a second branch completion policy.

| Selected workflow/delivery | Completion gate | Optional standard gates | Restrictions |
| --- | --- | --- | --- |
| Repository change, local landing | `local-merged` | `timer` | Actual issue Git branch/worktree required |
| Repository change, GitHub landing | `pr-merged` | `timer` | Intended GitHub repository/base/head bound |
| Notes/research/plan | None | `timer` | Findings still require explicit completion |
| Service operation / ops | None | `timer`; `production-check` only by explicit policy | Production executor/context required |
| Project configuration | None | None initially | Existing scoped delivery unchanged |
| No actual Git worktree / outside Git | No local merge | Workflow-compatible prerequisites only | Branch delivery errors; no primary-checkout fallback |

The table specifies the proposed standard defaults. Projects can explicitly replace
optional lists with compatible custom gates. Gate eligibility never broadens role
or workflow authority. `production-check` is exported but absent from every default
optional list and disabled until section 7's policy exists.

Manual waiting is always available for every workflow, including every row above
and configurations with zero eligible gates. Workflow gate lists and executor
permissions control only gated waits; they cannot remove the manual path. Existing
human-action and chat-resume safeguards still apply; availability is not permission
to impersonate a human or continue without a restored claim.

A prerequisite MUST use `on_pass = wake`; a completion gate defaults to `close`
and MAY use `wake` for specifically recorded work after landing. Reject `close`
on a prerequisite rather than silently changing intent. Timers, custom prerequisites,
manual waits and human resume cannot discharge required branch landing. A completion
receipt binds the accepted revision and intended destination; additional branch
changes invalidate its sufficiency for closing. Human resume authorizes continuation,
not fabrication of a landing receipt. Manual close retains its existing human
policy/authority boundary; gate-based automatic completion MUST enforce landing.

### Worked schema-2 extension

These two **proposed** files use actual routes, exports, resource references and
workflow-keyed binding conventions. New gate fields are not valid current config.
The custom handler file is a trusted project-owned resource, not an agent input.

`.trk/config.toml`:

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"
team = "gates/bundle.toml"

[workflows.repository_change]
extends = "std.workflows.repository_change"
gates = ["std.gates.timer", "team.gates.report-ready"]

[routes.change]
agent = "std.agents.implementer"
workflow = "workflows.repository_change"

[bindings.landing]
"workflows.repository_change" = "std.landings.local_merge"

[queue]
interval = "5m"
timeout = "10m"
max_wakes = 5
```

`.trk/gates/bundle.toml` (relative import anchored at the canonical config directory):

```toml
schema = 2

[exports.gates]
report-ready = "gates.report_ready"

[gates.report_ready]
description = "Observe an approved report identifier until its immutable report is ready"
purpose = "prerequisite"
permissions = ["report:read"]
interval = "5m"
timeout = "30s"
handler = { kind = "executable", argv = ["./bin/report-ready"], protocol = "exit-v1", context = { report_service = "approved-reports" } }

[gates.report_ready.parameters.report]
type = "string"
required = true
max_bytes = 64
description = "Report ID, not a URL or command"
```

The standard landing resources would add, respectively,
`gate = "gates.local-merged"` and `gate = "gates.pr-merged"` in their owning
manifest (or qualified private-import refs if defined elsewhere). Public spellings
are `std.gates.local-merged` and `std.gates.pr-merged`. This is a proposed bundle
addition, not a claim those definitions currently exist. Re-exported definitions
resolve their internal handler dependencies in the defining bundle.

The custom gate needs no change to trk: the trusted executable parses the two JSON
data objects described below, validates report IDs against its read-only API,
returns 75 while generating, 0 when ready, and an error with a bounded diagnostic
if cancelled or unauthorized. It MUST NOT construct a shell command or fetch an
agent-supplied URL. The selected role must already permit the report read.

## 3. Discovery and atomic acceptance

One resolver MUST power issue briefings, proposed `trk gates --issue ID --json`,
and `trk wait` validation. It uses the recorded selected workflow/landing plan,
current compatible trusted policy and actual workspace identity; later config must
not silently replace a live session's selected plan. New sessions can explicitly
select changed policy. Discovery is read-only: no handlers, credential probes,
worktrees or commands are run. It reports configured eligibility separately from
unprobed runtime availability, origin, defaults and disabled/missing prerequisites.

Briefings MUST always offer the reason-only manual path, even when no gate is
eligible, alongside every permitted gate's name, description, required parameter
names/types, continuation restrictions and a concrete CLI example. Show why an
export is disabled; do not advertise it as runnable. In the worked local `change`
route the briefing includes this manual choice (not a gate-table entry):

```sh
trk wait trk-demo --reason "Which report should I inspect?" --json
```

The eligible gates are:

| Gate | Required inputs | Example (proposed CLI) |
| --- | --- | --- |
| `local-merged`: verify and land the accepted issue revision | None | `trk wait trk-demo --gate local-merged --reason "land verified document" --json` |
| `timer`: resume pending work after a deadline | `after` duration or `at` instant; wait reason | `trk wait trk-demo --gate timer --param after=20m --reason "inspect report after cooldown" --on-pass wake --json` |
| `report-ready`: observe the configured report service | `report` string | `trk wait trk-demo --gate report-ready --param report=rpt-42 --reason "read report and finish analysis" --on-pass wake --json` |

Short names are accepted only when uniquely eligible; qualified names always work.
No fuzzy match, arbitrary definition invocation, executable path or code parameter
is accepted. The JSON envelope remains the usual `ok`/`data` or `ok`/`error` shape.
Example discovery projection (origins in full output include existing structured
bundle/field/span/import/export provenance):

```json
{
  "ok": true,
  "data": {
    "issue": "trk-demo",
    "workflow": "workflows.repository_change",
    "landing": "std.landings.local_merge",
    "manual": {"available": true, "example": "trk wait trk-demo --reason \"Which report should I inspect?\" --json"},
    "gates": [
      {"name": "local-merged", "reference": "std.gates.local-merged", "description": "Verify and land the accepted issue revision", "parameters": {}, "purpose": "completion", "default_on_pass": "close", "availability": "unprobed"},
      {"name": "timer", "reference": "std.gates.timer", "description": "Resume pending work after a deadline", "parameters": {"after": {"type": "duration", "required": false}, "at": {"type": "instant", "required": false}}, "constraints": ["exactly one of after/at", "nonblank wait reason"], "purpose": "prerequisite", "default_on_pass": "wake", "availability": "unprobed"},
      {"name": "report-ready", "reference": "team.gates.report-ready", "description": "Observe an approved report identifier until its immutable report is ready", "parameters": {"report": {"type": "string", "required": true, "max_bytes": 64}}, "purpose": "prerequisite", "default_on_pass": "wake", "availability": "unprobed"}
    ]
  }
}
```

Acceptance selects `manual` for a reason-only request and `gated` for `--gate`.
Before releasing the active claim, both variants MUST validate the nonblank pending
reason and current actor/claim authority, allocate a wait ID and snapshot the shared
revision, original claim/session and workflow/landing obligations. Recheck
claim/lifecycle/config generation and commit the accepted wait and claim release
atomically. Replacement, including a kind change, creates a new ID under the same
authority and in-flight-operation safeguards, never mutates an accepted snapshot.

For `gated`, additionally validate eligibility, exactly one gate, exact typed inputs,
permitted continuation, pass-wake guard, static wake route for `wake`, execution
policy and required bound identities. Read scripts into immutable storage before
accepting; snapshot inputs/context, schedule and any computed deadline atomically.
`--gate` and legacy `--condition` are mutually exclusive. Two gates and unknown
parameters are errors. Legacy shell admission remains the separate compatibility
path in section 10, never a reason-only/manual request.

For `manual`, reject all gate-only inputs, including `--param`, `--script-file`,
`--every`, `--on-pass` (even `close`), deadline/interval/timeout, continuation,
handler or execution-context overrides. Do not read a script or resolve a handler
for a rejected manual request. Manual snapshots MUST NOT contain gate, definition,
inputs, handler, deadline, interval, schedule, `on_pass`, continuation or result
fields, even as null/default values. They inherit no execution defaults.
Rejected requests leave the claim intact and execute nothing. Neither issue prose
nor pending reasons are template source.

Proposed accepted-wait JSON projections use the same shared fields and explicit
`waiting.kind` discriminator. Omitted authority/origin details remain in full output:

```json
{
  "ok": true,
  "data": {
    "issue": "trk-demo",
    "state": "waiting",
    "claim": null,
    "waiting": {
      "kind": "manual",
      "wait_id": "wait-16",
      "revision": 8,
      "accepted_at": "2026-12-05T20:00:00Z",
      "pending_work": "Which report should I inspect?"
    }
  }
}
```

```json
{
  "ok": true,
  "data": {
    "issue": "trk-demo",
    "state": "waiting",
    "claim": null,
    "waiting": {
      "kind": "gated",
      "wait_id": "wait-17",
      "revision": 9,
      "accepted_at": "2026-12-05T20:05:00Z",
      "pending_work": "read report and finish analysis",
      "gate": "team.gates.report-ready",
      "definition_fingerprint": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "inputs": {"report": "rpt-42"},
      "context": {"workflow": "workflows.repository_change", "report_service": "approved-reports"},
      "schedule": {"interval": "5m", "timeout": "30s", "next_check_at": "2026-12-05T20:05:00Z"},
      "on_pass": "wake"
    }
  }
}
```

## 4. Handler data, pinning and runner contract

This section applies only to `kind = gated`. A manual wait never constructs a
handler request, attempt or gate result.

A handler receives a versioned request with separate `inputs` and trusted `context`
objects. All agent-controlled strings are literal data, never templated into argv,
environment names, resource paths or shell source. The trusted runner supplies issue,
wait/attempt IDs, selected workflow/landing, actor authority, repository/worktree/
branch/base identities as applicable, accepted revision, policy fingerprint and
limits. Gate-specific allowlists minimize context; secrets are opaque executor
handles, never serialized credentials. A caller cannot override context using inputs.

For example, the custom executable receives one JSON request on stdin:

```json
{
  "protocol": "exit-v1",
  "inputs": {"report": "rpt-42"},
  "context": {"issue": "trk-demo", "wait_id": "wait-17", "attempt_id": "attempt-1", "workflow": "workflows.repository_change", "report_service": "approved-reports", "timeout_ms": 30000}
}
```

`report_service` is trusted handler policy, not a CLI option. A malicious report
value such as `$(touch /tmp/x)` stays JSON text and is rejected as an invalid ID;
no shell parses it. Shell syntax has no meaning for normal gates.

Project handlers use fixed `argv`, with a required explicit executable path (no
PATH search). Relative executables resolve against their canonical owning manifest
directory, contained there like prompt resources; cwd is that origin directory,
not the caller's cwd. Additional argv elements are fixed literals. Embedded gates
use named embedded handlers; they never fall back to checkout files. A trusted
executable script may declare its interpreter as part of its pinned execution
contract, but normal inputs never become interpreter source. There is no generic
`sh -c` adapter for gate inputs.

Acceptance pins definition identity and effective digest, protocol/input schema,
handler argv and executable/content digest, interpreter/runtime identity, trusted
execution policy/context, workflow/landing binding, verification command and limits.
Trusted handler dependencies must be included in its declared artifact fingerprint;
pinning a mutable wrapper alone is insufficient. Before each attempt recheck those
identities. Removed or changed code/policy, missing executable or unavailable pinned
built-in version produces `needs_attention` with `handler_missing` or
`definition_changed`; never run a newer same-named handler silently. A permitted
recovery explicitly rebinds under current policy through a new accepted wait, after
inspection. Security revocation always wins over a pin: old snapshots grant no
right to keep executing a disabled credential/executor policy.

Executable adapter `exit-v1` is sufficient; no SDK or service is required:

| Exit/result | Outcome | Evidence and behavior |
| --- | --- | --- |
| 75 | `pending` | Bounded diagnostic; schedule next check, do not wake |
| 0 | `satisfied` | Bounded diagnostic/receipt; apply accepted continuation |
| Other exit, signal, timeout, missing handler | `needs_attention` | Preserve classified failure and bounded redacted diagnostic; bounded failure wake or reopen |

Built-in handlers may produce structured evidence directly. Executables' stdout
and stderr are untrusted evidence, not commands or instructions. Default combined
capture is 16 KiB, summary 2 KiB, with explicit truncation flags and original byte
counts; at most 20 evidence entries, each at most 1 KiB. Strip terminal control
sequences; redact secrets before durable storage. Durable result IDs and identity
receipts cannot be truncated away. Invalid protocol output is a non-transient
handler error, not pending. Permission/authentication errors, wrong identities,
conflicts and verification failures MUST NOT become indefinite 75 retries.

Schedule uses existing `[queue] interval` (default 5m), per-wait `--every` override
where meaningful, and `[queue] timeout` (default 10m). Definition timeout may only
lower the project ceiling; no input can raise it. First ordinary check is due
immediately. Pending schedules from completion of the last attempt; a retry does
not re-accept inputs. All attempts are noninteractive and bounded; no watch command
or handler sleep until a distant deadline. The runner exposes due time, last result,
next check, stalled reason and estimated starts through the existing schedule;
ETAs are not execution or exact-time guarantees. Disabled/down runner means stalled,
not a failed gate or completed issue. Manual waits are excluded from this schedule.

Retain the existing project lock, process-group termination and conservative
live/unknown-owner checks. Kill lingering children before releasing attempt
ownership. Crash recovery first establishes that the previous attempt cannot still
run. Durable attempt IDs prevent concurrent execution and applying stale results;
compare wait ID and lifecycle revision before applying any result. Interrupted
attempts have no invented success. Pure observations may retry; mutating handlers
must reconcile a persisted operation receipt before retrying. Production scripts
have the stricter replay rule below. Dry-run executes no handler, script, credential
probe, verification or side effect, and computes no new accepted deadline.

## 5. Standard export: `pr-merged`

**Description:** observe the intended issue PR until it is merged to its intended
base; report actionable failures without acquiring merge authority.

- Parameters: required `pr`, positive integer PR number; no repo, base, branch,
  query, script or credential parameters. Default completion disposition `close`;
  optional `wake` records post-landing pending work and uses the existing guard.
- Trusted context: provider/repository identity, intended base, issue head repository
  and branch identity, accepted head revision and selected GitHub landing policy.
  PR updates may advance the head only on that bound issue branch; each observation
  records current head OID and verifies checks belong to it. Retargeted/replaced head
  or base identity needs attention. A deleted head after merge is acceptable only
  with provider-backed retained identity/merge evidence; uncertainty is not success.
- Authority: read PR, merge and current-head check metadata only. Existing provider
  authentication is selected by trusted project policy with minimum read scopes.
  Tracking grants no approval, review submission, CI rerun, push or merge permission.
- Defaults: 5m interval and 10m project attempt ceiling unless lowered by policy.
  Retry transient connection/TLS/read failures at most three lookups per attempt,
  two seconds apart within that ceiling. Exhaustion needs attention; authentication,
  permission, not-found or malformed response fails immediately. Rate limiting may
  use a server retry hint only within this same bounded lookup budget.
- Results: merge to bound base with verified issue head identity is satisfied;
  open with review/CI pending, unresolved threads, approval without merge or unknown
  mergeability is pending. Closed unmerged, conflict, wrong destination, or failing
  **current-head** CI is needs attention. Old-head failures do not poison a new head.
- Evidence: PR URL/number, repository/base/head identities and observed OID, state,
  merge commit/time when satisfied, or bounded failing job names/statuses/URLs and
  observation time. No tokens or complete provider payloads.

Proposed GitHub-composition CLI (not the worked local route):

```sh
trk wait trk-pr --gate pr-merged --param pr=42 --reason "deliver issue branch through PR 42" --json
```

Example recovery: conflict on base `main` wakes the owner with PR/head/job evidence;
repair under existing branch authority, then accept a new wait on PR 42. A closed
unmerged PR needs an explicit replacement decision/new PR input; do not merge or
switch repositories automatically. An unavailable observer reopens with the query
failure rather than claiming that CI failed.

## 6. Standard export: `local-merged`

**Description:** reconcile guarded, verified landing of the accepted issue revision
through the existing serialized local delivery policy. This handler mutates Git;
it is not merely an ancestry observer and introduces no secret approval step.

- Parameters: none. Reject all user path, repo, branch, base and verification inputs.
- Trusted context: canonical primary repository identity, actual recorded issue
  worktree and configured issue branch, accepted clean committed issue revision,
  configured base ref, selected local landing policy, pinned `[run] verify` command
  (possibly empty), Git execution identity and limits. No worktree means unavailable;
  `TRK_WORKTREE`'s legacy fallback directory is not proof of a Git worktree.
- Permission: only the selected branch landing authority, issue-worktree integration/
  verification and guarded primary fast-forward. No reset, force push, arbitrary
  checkout switch, automatic stash, unrelated commit or bypass of dirty work.
- Defaults: immediately due, serialized; timeout is the 10m project ceiling. Any
  verify nonzero exit, **including 75**, is needs attention. Empty verification
  skips only verification, not integration or landing.

Reconciliation MUST perform these steps:

1. Verify recorded repository/worktree ownership, issue branch, clean index/worktree,
   accepted revision and compatible landing policy. Reject unexpected user commits
   or dirty state. Persist operation identity and accepted revision before mutation.
2. Read the **current** base OID, integrate it into the accepted issue branch, abort
   conflicts created by this operation, and verify the combined result in the issue
   worktree. The trusted verification string retains its existing opaque shell
   semantics; it is never constructed from gate inputs.
3. Persist the resulting combined OID, base OID, accepted revision ancestry,
   verification command fingerprint/result and operation stage before publishing.
4. Guard the primary checkout: same repository, configured base checked out, clean
   index/worktree and unchanged observed base. Fast-forward only to that exact
   verified combined OID while holding the project landing lock and guarding the ref
   update against concurrent writers. Git worktree/index locking and before/after
   checks must prevent overwriting concurrent/dirty work; cooperating writers serialize.
   If the base moved, do not publish stale verification: re-integrate and reverify
   in a later bounded attempt or return needs attention with the concurrent change.
5. Record a durable landing receipt, then acknowledge satisfied. The receipt names
   operation/wait, repository/base, accepted revision, integrated base, verified OID
   and observed published OID. Only its accepted revision is discharged.

If publication succeeds but acknowledgement crashes, reconcile the persisted exact
verified OID and operation: the intended base containing that OID plus its pinned
verification receipt permits acknowledgement, even if base subsequently advanced.
Do not land whatever the issue branch happens to point to now. If Git changed before
its operation stage could be persisted, inspect recorded old/new OIDs and ancestry;
ambiguous ownership needs attention, not guessed success or another merge. Never
rerun arbitrary verification just to reconstruct a lost receipt after publication.

Results/evidence: satisfied includes that landing receipt; needs attention includes
stage, bound OIDs and bounded conflict/dirty/verification diagnostics. Pending is
reserved for a safely deferred bounded reconciliation, not permanent conflicts or
verification errors. The project queue already serializes landings; external writers
can still cause guarded failure. Crash-safe does not mean unconditional exactly-once
shell verification: verification must be repeat-safe before publication.

```sh
trk wait trk-demo --gate local-merged --reason "land verified document" --json
```

Recovery: primary dirty state reopens/wakes without touching it. Owner records the
diagnostic and obtains cleanup by its owner, then submits a new wait. Conflict repairs
or additional issue commits require new accepted revision/context; no hidden reset.

## 7. Standard export: `production-check`

**Description:** evaluate an agent-submitted immutable script against an explicitly
authorized, isolated, read-only production observation context. This is the deliberate
exception to normal gates' data-only inputs. It is not a general shell execution gate.

Proposed trusted project-only configuration adds `gate_execution` as a typed map
keyed by gate reference, resolved to defining identity. Each entry has `enabled`
(default false), `workflows` (explicit eligible workflow refs) and `context`
(operator-provisioned executor profile identifier, not a script-selected target).
Profiles are fixed execution policy, not another queue or plugin service. The
operator must independently provision and attest the isolation contract below.
The whole entry replaces; imports cannot enable a project executor implicitly.
For example, these additions to a standard composition explicitly opt ops in:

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
context = "production-observation-readonly-v1"
```

The profile ID resolves only through trusted operator provisioning, with no agent
override or discovery fallback. This proposed policy entry authorizes the bounded
observation capability, not production operations beyond it.

- Parameters: required `script` of type script; nonblank pending work reason. Proposed
  CLI `--script-file FILE` reads up to 16 KiB of UTF-8 script bytes at acceptance,
  stores immutable contents plus SHA-256, and supplies the script parameter. It is
  mutually exclusive with another script submission. A digest-bound immutable
  artifact reference MAY replace contents, but retrieval must verify the digest;
  mutable path/URL alone is never an accepted script. File path is not executed later.
- Trusted context: operator-selected executor identity, immutable image/interpreter
  digest, approved production observation dataset/service, audience and read scopes,
  egress policy, limits, audit identity, wait/attempt IDs and script digest. Agent
  cannot select executor, target, credentials, mounts, interpreter or privilege level.
- Defaults: **disabled**, absent from default workflow lists. Enabling requires
  trusted project policy both listing it for an eligible workflow (initially ops)
  and binding an operator-selected execution context. Shipping/importing the
  definition grants nothing. Missing, revoked or unverifiable isolation rejects
  admission without releasing claim; later loss produces needs attention, not a
  silent local privileged `sh -c` fallback.
- Disposition: prerequisite, `wake` only; passing means pending operational work can
  continue, never that an operation or issue is complete. Default interval 5m;
  execution wall limit 30s, lowered by project ceiling, output limits from section 4.

### Required executor security boundary

The runner transports script bytes as data to the fixed trusted executor; only
inside that executor's explicitly selected isolated interpreter do they become
code. An executable name, a shell `-r` option, script syntax inspection, naming a
gate read-only or killing it on timeout does **not** establish read-only authority.
The executor MUST enforce all of:

- Disposable unprivileged sandbox/VM with no host filesystem, sockets, agent home,
  tracker DB, cloud metadata, writable production mounts or host process access;
  read-only image, bounded scratch space, CPU/memory/process/runtime quotas and no
  escape to privileged executor control APIs. No live production host shell.
- Egress denied except an operator-selected observation broker, with method/resource
  allowlists that expose bounded non-sensitive read models, not arbitrary production
  HTTP/SQL. No production write credential exists in the sandbox. A read-only DB
  login alone is insufficient if it permits side-effecting functions, file access,
  administrative calls or unbounded expensive reads. Broker enforces read semantics,
  query cost and request limits regardless of the script's wording.
- Short-lived workload identity held by the broker/executor, unavailable as script
  text, argv, environment or readable files. Scripts cannot obtain raw credentials;
  scoped observation access must not expose secrets that could be printed/exfiltrated.
  Redact residual sensitive diagnostics before bounded evidence/history capture.
- Executor policy is authenticated, pinned and audited with script digest and attempt
  identity; refuse execution if the boundary or read-only enforcement cannot be proven.

No production mutation is authorized, including via ostensibly read requests with
side effects. Local disposable scratch writes are not production authority. Operators
must provision this boundary separately; trk's trusted config and model tool policy
are not substitutes for it. Disabling the executor revokes future attempts immediately.

### Execution, results and recovery

The pinned script interpreter executes bytes without runner-side interpolation.
Exit 0 = observation passed, 75 = healthy observation not yet at threshold, other
exit/signal/timeout = needs attention. Malformed broker data/auth failure is an error,
not pending. Evidence contains script digest, executor/policy identity, observation
time, bounded sanitized metrics and exit classification, never secrets or raw data
dumps. Script output remains untrusted evidence; it cannot request extra tools.

A pending result authorizes a later **scheduled** attempt only under the same
accepted read-only policy, with a new attempt ID and fresh bounded workload identity.
Completed attempts are never replayed to redeliver notifications. Runner-crash or
lost executor response is an indeterminate attempt: query the executor's durable
receipt by attempt ID without executing; if unavailable, needs attention. Do not
blindly rerun a script whose result was lost. Expiry/delivery failure of a restored
claim never replays the script. A replacement must inspect the recorded digest,
result, pending work and policy, then explicitly accept a new wait if appropriate.
Dry-run shows digest, limits and redacted context binding, executes nothing and
obtains no credentials. Operator authorization of a new context is not inferred
from prior success or a human chat message.

Small useful proposed ops example, with no real credential or target in script:

```sh
# Executed only in the explicitly enabled isolated executor.
# observe is the fixed broker client in the pinned image; target is policy-bound.
n=$(observe count --metric unhealthy_replicas) || exit 1
case "$n" in
  0) printf '%s\n' 'unhealthy_replicas=0'; exit 0 ;;
  1|2|3) printf '%s\n' "unhealthy_replicas=$n"; exit 75 ;;
  *) printf '%s\n' 'unexpected count or unsafe condition'; exit 1 ;;
esac
```

Save those immutable submission bytes as `health-check.sh`, then (proposed CLI):

```sh
trk wait trk-ops --gate production-check --script-file health-check.sh --reason "read the healthy snapshot and record rollout findings" --on-pass wake --json
```

The precondition is trusted ops workflow opt-in and an already selected compliant
executor; the command has no executor/credentials/target options. Pending with two
unhealthy replicas schedules another bounded read. A zero count wakes for findings.
A denied request to a write endpoint or attempt to access host files fails within
the isolation boundary, with sanitized evidence; it cannot mutate production.
An unavailable executor requires operator repair or an explicitly different eligible
wait, never execution on the queue host. An untrusted script can lie about success;
its result is not an independent attestation, merge receipt or authorization.

## 8. Standard export: `timer`

**Description:** wake for stated pending work at or after one persisted deadline.

- Parameters: offer both `after` (positive duration, e.g. `20m`) and `at` (RFC3339
  instant with explicit offset), requiring **exactly one**; nonblank wait reason
  describes pending work. Normalize the instant to UTC. Invalid/overflowing duration,
  missing timezone or both/neither forms reject before claim release. Past absolute
  instants are accepted and immediately due. No branch/path/script parameters.
- Trusted context: acceptance timestamp, one computed UTC `deadline`, wait identity,
  pending work, continuation authorization and pass-wake guard. Clock is the project
  runner's UTC clock; this is not a monotonic elapsed-time or exact-time promise.
- Permissions: read clock/schedule only. No sleeping process or external time service.
- Defaults: prerequisite and `on_pass = wake` only. First check is scheduled at the
  stored deadline, not immediately; `--every` is rejected as meaningless. Relative
  duration is evaluated **once at acceptance**, never on retry, dry-run or restart.
- Results: before deadline pending; at/after deadline satisfied. Restart after an
  overdue deadline makes it eligible immediately, but serialization/down runners can
  delay delivery. Forced early queue runs remain pending without moving the deadline.
  Evidence includes acceptance time, deadline, observation time and pending reason.
  Clock/read/storage failure is needs attention, not success.

```sh
trk wait trk-notes --gate timer --param after=20m --reason "inspect report after cooldown" --on-pass wake --json
# Alternative submission, not a second wait in the same turn:
trk wait trk-notes --gate timer --param at=2026-12-06T14:00:00Z --reason "inspect report after cooldown" --on-pass wake --json
```

**Repeat policy:** use the existing one-successful-pass-wake guard for the original
session across all gates. One timer can wake it autonomously; a second pass-wake
request in that session is refused with the claim intact, not converted to close.
Pending timer polls consume neither guard nor failure budget. Failure wakes retain
the failure budget and do not grant a new successful-pass allowance. Updating a wait,
changing reason/duration, switching gates, reopening or renewing a claim MUST NOT
launder the session's consumed guard.

Repeated timer-driven work is supported only through explicit human continuation:
the agent may enter a manual decision wait explaining the spent allowance;
a guarded human CLI resume can explicitly authorize **one** further pass-wake for
that session, recorded as a separate authorization event and consumed atomically.
An ordinary human resume without that explicit authorization does not replenish it;
chat-report resume never replenishes it. This proposed one-shot authorization is
not an unbounded timer loop or permission for agents to resume themselves. The exact
future human CLI spelling is intentionally not prescribed here. Existing human
resume safeguards remain; there is no automatic new session per timer. Timer is
useful for one-off cooldowns without making indefinite autonomous polling a default.

Recovery: an overdue restarted timer wakes once with the original deadline. If
delivery fails or its restored lease expires, open with “timer satisfied; inspect
report after cooldown remains pending,” not done and not a rescheduled relative timer.

## 9. Exact wake provenance and lifecycle disposition

For a gated wait, when applying a result, atomically record that exact result and
the restored claim's immediate `cause = {kind: gate_result, wait_id, result_id}`
alongside fresh claim/lease and counters. Persist delivery attempts separately,
tied to the exact claim and cause. Never identify a wake by gate name, input
equality, condition string, latest history entry, recursive claim ancestry or any
earlier pass marker.

### Manual lifecycle and human restoration

Accepting a manual wait ends the claim, not the session. It has no due time, polling,
attempts, handler outcomes, automatic wake or automatic close, including during
queue dry-run, forced runs, restart or clock advance. Apart from an authorized wait
replacement, only explicit human-directed lifecycle actions end it: authorized human
close (done or abandoned under existing policy), reopen for new work, guarded human
CLI resume, or an eligible same-session chat-reply report. A note, send, notification
or mere receipt of text restores nothing.

Human CLI resume remains human-authorized, requires an actual nonblank message and
the existing original-session liveness/launcher/delivery checks, and may resume
either wait kind subject to in-flight-operation guards. Agents MUST NOT invoke that
authorization path autonomously. For manual waits only, when `[wait] chat_resume`
permits it, the same original waiting agent may report an actual unmarked human
reply received in that chat, verbatim. This is an agent-attributed report, not human
CLI authorization; it retains existing same-agent/no-active-claim safeguards and
performs no launcher delivery or liveness probe. Gated waits always reject chat
resume. With chat resume disabled, present the exact human command
`trk resume trk-demo --message "<your decision>" --json` (substitute the real ID);
if the person replies only in chat, repeat that command, do not resume.

All `[trk-delivery source=<source> actor=<actor>]` wrappers, even those quoting
humans, plus notes, tool results, handler output and agent-generated text are
ineligible as chat replies. Never manufacture, paraphrase or relay a supposed reply.
Restore and verify the exact original claim with a fresh lease before continuing.
Keep CLI human authorization and agent chat-report attribution distinct in history;
both preserve failure counters and do not replenish the pass-wake guard.

Each successful restoration atomically references its exact event as its immediate
cause: `{kind: human_resume, wait_id, event_id}` or
`{kind: chat_reply, wait_id, event_id}`. The durable event preserves the exact human
message, reporting/authorizing actor and original wait/session identity. Neither
cause has a `result_id` or synthesizes a gate result. Expiry or failed delivery
reports that event's unfinished continuation, not an earlier gate's outcome.
Failed restoration authorizes no work; inspect current state before recovery.
Late delivery failure may end only its exact restored claim, never a later one.

For example, a restored manual claim after an eligible chat report projects:

```json
{
  "ok": true,
  "data": {
    "issue": "trk-demo",
    "state": "claimed",
    "claim": {"cause": {"kind": "chat_reply", "wait_id": "wait-16", "event_id": "event-23"}},
    "event": {"event_id": "event-23", "actor": "agent:omp:demo-session", "message": "Inspect rpt-42.", "attribution": "agent_reported_human_reply"}
  }
}
```

Manual waiting/resumption never discharges a required landing or fabricates a
completion receipt. Authorized human close retains its existing policy boundary;
an agent resuming pending repository work still owes the selected verified landing.

### Gated recovery and disposition

For gated waits, a result snapshot sufficient for replacement work MUST survive
normal short-lived execution-history pruning: definition/handler identity, bound nonsecret inputs and
context, outcome, failure class, evidence/truncation, pending reason, intended
continuation, actual disposition, wake diagnostic and supported next action. Script
contents use their access-controlled immutable artifact/digest, not secrets in notes.
No old terminal is required to read this handoff or distinguish a condition failure
from lost delivery. Reading recovery data never executes a handler.

Example result projection after `report-ready` satisfied:

```json
{
  "ok": true,
  "data": {
    "issue": "trk-demo",
    "wait_id": "wait-17",
    "result_id": "result-19",
    "attempt_id": "attempt-1",
    "gate": "team.gates.report-ready",
    "outcome": "satisfied",
    "failure": null,
    "evidence": [{"summary": "rpt-42 ready", "truncated": false}],
    "pending_work": "read report and finish analysis",
    "disposition": "pass_woken",
    "wake": {"status": "delivered", "detail": "restored original eligible claim", "next_action": "read report and finish analysis"},
    "claim": {"cause": {"kind": "gate_result", "wait_id": "wait-17", "result_id": "result-19"}}
  }
}
```

A pass wake consumes the independent session guard but not failure `wake_count`,
even with `max_wakes = 0`. A needs-attention restoration increments the existing
failure counter, including failed delivery; new waits preserve that counter. At the
cap or without an eligible route/session, reopen with evidence. Do not launch a
replacement automatically. Eligibility, liveness and launcher checks retain existing
rules; the gate protocol itself requires no terminal or Rex, and direct completion
can run headlessly. Wake needs the existing delivery route; unavailable wake opens
with pending work rather than inventing runtime availability.

Expiry/delivery failure MUST inspect only the expiring/restored claim's immediate
cause. If A passed, then B failed, B's restored claim expiring reports **B failed**,
even if A and B have the same gate and identical inputs. If a human resume intervened,
report that resume's unfinished work with referenced earlier evidence only as context.
Late delivery errors may end only the exact restored claim, never a later claimant.
Stale results are `skipped`, with no close, new claim, budget use or branch mutation.
Mutating attempts must reserve their lifecycle operation before side effects and
block conflicting resume/replacement until it is reconciled; a stale result check
alone after mutation is insufficient.

A satisfied completion gate can close only when its receipt fulfills the selected
landing and no recorded post-landing work remains. Prerequisite satisfaction wakes
or reopens; issue completion still requires the deliverable/evidence and explicit
close after pending work. Waiting never satisfies blocker edges: only closed-as-done
counts under existing all/any rules. Guarded human resume, explicit manual waits
and chat-resume boundaries above are retained; sends, notes and handler output
authorize no continuation. Automatic failure recovery cannot reset either guard/budget.

## 10. Catalog rationale and legacy migration

The standard bundle exports **exactly four initial gates**: `pr-merged`,
`local-merged`, `timer`, `production-check`. Human input uses the explicit `manual`
wait kind, not a fifth gate. Another issue's completion belongs to blocker edges.
PR review, CI and mergeability are states of the PR handler, not separate chained gates.
A separate CI/build-complete gate for non-PR jobs is the strongest future candidate
when a real workflow needs it; it is not a built-in in this proposal. Small custom
gates use the explicit executable contract in section 2 without extending trk.

Legacy conditionless waits migrate to `kind = manual`, preserving reason, original
claim/session, history and attribution. Retain an existing stable wait identity or
allocate one with an explicit legacy-record link and lifecycle revision; do not
invent a handler, gate result or human reply. Drop obsolete execution defaults from
the new manual payload without scheduling, waking or closing it. Existing chat-resume
policy stays effective; manual availability is not a new configurable permission.

Existing shell waits MUST NEVER map to manual, even if empty-looking, disabled,
stopped or held for decision. They MUST NOT be parsed into inferred gates,
interpolated as new config, automatically re-executed by migration, or treated as
authorization for production scripts. A future rollout MUST inventory active shell
waits and expose full command, declaring claim/worktree, schedule, on-pass policy, counters and known
execution state for **manual inspection**. Preserve original IDs/history/evidence.

Choose explicitly per wait:

1. **Drain:** retain the existing legacy command and semantics under its already
   recorded execution policy, visibly labelled legacy shell execution. Merely
   upgrading or dry-running must not execute it. Do not auto-enable a stopped queue.
2. **Replace:** an authorized owner inspects intent and authority, waits for any
   in-flight attempt to stop/reconcile, and submits validated named-gate inputs under
   a legitimate claim or guarded human continuation. Create a new wait linked to the
   old ID; preserve counters/guard. Do not extract executable code from prose.
3. **Hold for decision:** disable further execution for that legacy wait through an
   explicit audited migration action, retain pending work and evidence, and use the
   normal human/replacement lifecycle. Keep it labelled held legacy shell execution,
   not manual or satisfied. A later authorized reason-only submission is a new manual
   wait linked to the legacy wait, never a reclassification of the shell snapshot.

Unknown live legacy executions retain runner ownership until conservative recovery
or existing human stale-lock procedure proves them stopped. Inspect possible local
merge-before-ack manually; old shell history is not a new gate receipt. Legacy
privileged production commands require separate operator inspection/authorization,
not a grandfathered isolated executor grant. Migration supplies a compatibility
window and explicit drain report before removing legacy admission/execution; no
silent change to already accepted behavior or automatic command authorization.

## 11. Testable acceptance scenarios for implementation

These are future behavioral requirements, **not tests claimed to pass today**.
Document review validates examples and consistency only.

| Scenario | Required observation |
| --- | --- |
| Import without activation | Importing all four exports adds no eligible gates, routes, privileges or executions |
| Workflow eligibility | Local change exposes local completion plus optional timer; GitHub change exposes PR completion; notes/ops get no landing; no actual worktree refuses local merge |
| Shared discovery | Briefing and `gates --issue` show the same always-available manual path plus eligible gates with descriptions, typed inputs, origin and commands; zero eligible gates still shows reason-only manual admission |
| Bad requests | Wrong gate, two gates, gate plus shell condition, unknown/wrong/duplicate inputs, path to local merge, timer both/neither forms and prerequisite close all fail with original claim intact |
| PR pass/pending | Correct PR merged to intended base satisfies; review/CI pending, unknown mergeability or approved-but-open retries without claim/close |
| PR failures | Closed-unmerged, wrong repo/base/head, conflict and failing current-head CI need attention; old-head failure ignored; auth fails immediately, three transient lookups exhaust to attention |
| Local landing | Integrate current base, verify combined result and guarded fast-forward; empty verify still lands; verify 75 fails; conflict/dirty primary leaves primary unchanged |
| Concurrent local writer | Base advances or primary dirties during verification: guarded publication refuses, reverify current combined result before any later publish; no overwrite/reset |
| Local crash | Crash after publish before ack reconciles exact stored OID/receipt; changed issue branch cannot land unrelated revision; ambiguous receipt needs inspection |
| Disabled production | Export/import alone cannot submit; missing or noncompliant executor rejects before release; revoked executor after acceptance fails closed without local fallback |
| Production code boundary | Script metacharacters are transported unchanged as immutable data; attempts to select target, read host files, fetch credentials or mutate production are denied by executor/broker, not string filtering |
| Production results/replay | 75 reschedules bounded read, 0 wakes for findings, timeout/error preserves evidence; lost attempt queries receipt only; expired claim never replays script; dry-run runs nothing |
| Timer acceptance | Relative `20m` computes one UTC deadline; timezone normalization and past absolute time work; invalid/overflow duration rejects; forced early run does not move deadline |
| Timer restart and guard | Restart overdue wakes once at/after original deadline; subsequent timer refused after guard consumption; explicit human one-shot authorization permits exactly one more, never auto-renews |
| Custom executable | Fixed origin/argv receives separate inputs/context; shell metacharacters in report ID never execute; 75/0/error mapping, missing/changed handler and bounded output behave as specified |
| Crash/ownership | Two runners cannot execute same attempt; unknown/live previous process group prevents takeover; stale lifecycle result is skipped without touching later claim |
| Same-gate causality | A passes and wakes; B with identical gate/inputs fails and wakes; B lease expiry or delivery failure names B/result B, never ancestral A; repeated B waits have distinct IDs |
| Human-resume causality | Human CLI resume between gate wakes records exact human authorization/event/message; eligible manual chat resume records the agent's verbatim report as a distinct cause; expiry/delivery failure identifies that event, never an ancestral gate result; neither bypasses the guard |
| Independent counters | Failure wake increments budget; pass wake does not; replacement waits preserve both; cap/unavailable delivery reopens with exact evidence/pending work, not successful completion |
| Headless recovery | Read failure, outcome, disposition, pending reason and supported next action without old terminal; never run code to reconstruct the handoff |
| Manual acceptance and JSON | Reason-only CLI atomically releases claim into `waiting.kind = manual` with shared ID/revision/reason; gated CLI emits `kind = gated` and its required payload; absent/unknown kind or mixed payload is rejected |
| Manual invalid inputs | Each gate-only input (`--param`, `--script-file`, `--every`, `--on-pass close`/`wake`, deadline, interval, timeout, continuation, handler/context) rejects with original claim intact, no file read or execution; no gate defaults leak into manual JSON |
| Manual inactivity | Advance clock, restart, force queue run and dry-run: no attempts, polling, gate result, automatic wake/close, deadline or next check for manual; unavailable gates/runner cannot disable manual admission |
| Manual human actions | Authorized human close/reopen and guarded CLI resume work; eligible same-agent unmarked chat reply restores only when enabled; disabled chat reports, different agents, marked deliveries, notes/send/tool/handler text and every gated chat resume are refused without restoration |
| Manual restoration and landing | Claim references exact human-resume/chat-reply event with verbatim message and distinct attribution, never `result_id`; restoration failure grants no claim; expired restoration names pending human work; required branch landing remains owed |
| Manual replacement | Authorized manual→gated and gated→manual replacements get new IDs/revisions and preserve prior snapshots/counters/guard; in-flight mutating attempt blocks replacement until reconciled |
| Legacy migration | Conditionless waits become explicit manual snapshots with original identity/history and no execution defaults; shell waits (including stopped/held/empty-looking) never do; inspect/drain/replace/hold preserves legacy execution label and requires explicit authority |

Implementation must add tests at the resolver, acceptance transaction, runner and
claim-recovery boundaries, including controlled clocks and fault injection around
publish/ack and restore/delivery. This document's delivery changes no implementation.
