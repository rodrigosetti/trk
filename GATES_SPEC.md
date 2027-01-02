# First-class waiting gates — proposed contract

**Status: design record and normative contract.** The historical source issues
trk-hky and trk-z1a defined configurable gates and generic rendering without
depending on trk-71k, Rex, a specific terminal runtime or a new service.
These are historical keys, not live issue IDs. Named waits, execution and the
standard resources are implemented. The examples below use the
[per-user tracker](PER_USER_TRACKER_SPEC.md); abbreviated JSON projections
illustrate individual fields, not complete response schemas.

## 1. Baseline, boundaries and vocabulary

Read alongside [the configuration design](CONFIG_MODEL_SPEC.md), but use the
implemented [schema-2 contract](docs/config-schema-2.md) for existing grammar and
identity, and [waiting and queue](docs/waiting-and-queue.md) for existing lifecycle,
runner ownership, exit codes, guarded resume and wake budgets. Current definitions:
[standard exports](bundles/standard/bundle.toml),
[workflows](bundles/standard/workflows.toml),
[landings](bundles/standard/landings.toml) and
[gate definitions](bundles/standard/gates.toml),
[local binding](bundles/standard/local.toml).

One installation (`~/.trk` or `TRK_HOME`) owns one serialized waiting queue
for every repository and independent issue. Only a human controls its supervisor.
It uses the existing open/claimed/waiting/closed lifecycle. An accepted wait is an explicit
discriminated union: `manual` or `gated`; a gated wait selects exactly one gate.
A gate is not a state, queue, workflow, agent or completion policy. Manual is a wait
kind, not a gate, handler, export or configurable permission. No named queues,
gate chains, expression DSL, plugin service or implicit executable discovery are added.
An implementation MAY expose gate filters on the existing queue; filters MUST NOT
create independent merge lanes or circumvent the installation lock.

Filing with `--repo PATH` needs no registration and automatically trusts the
primary checkout's optional `.trk/config.toml`, including when the path is a
linked worktree. Without that selector, new work is independent even inside Git.
Discovery, waiting, execution and recovery use the issue's stored association,
not the invoker's or queue starter's checkout. Use complete, exact issue IDs
including leading zeroes. Dependencies share one graph; another issue's
completion, in any checkout or none, belongs on an edge, not in a polling gate.

Three distinct records MUST exist:

| Record | Identity and contents | Lifetime |
| --- | --- | --- |
| Gate definition | Trusted typed resource: description, input schema/constraints, display schema, handler, capabilities, defaults and origin | Reusable; importing does not activate it |
| Accepted wait (shared) | Unique `wait_id`, lifecycle `revision`, nonblank `pending_work` reason, acceptance time, repository snapshot or null and original claim/session identity; selected workflow/landing obligations remain bound | Immutable acceptance snapshot; replacement of either kind creates a new ID |
| Manual wait payload | `kind = manual`; no gate-specific payload or execution state | Waits for explicit human action; never scheduled |
| Gated wait payload | `kind = gated`; selected definition fingerprint, validated inputs, trusted execution context, schedule and `on_pass` | Exactly one gate pinned at acceptance |
| Gate result | Unique `result_id`, exact gated `wait_id`, attempt ID, runner-observed time, handler payload or classified runner error, and bounded evidence | Immutable observation; a gate-restored claim references this exact cause |

These are three record families; the accepted-wait rows describe its shared fields
and mutually exclusive variants. Human resume/reply events are separate lifecycle
events, not gate results. A missing gate is not the discriminator: `kind` is required.

`pending`, `satisfied` and `needs_attention` are **handler outcomes**, not issue
states. `passed`, `pass_woken`, `pass_replaced`, `pass_reopened`, `retry`,
`woken`, `replaced`, `replacement_failed`, `failed` and `skipped` describe
**queue run dispositions**. A satisfied prerequisite does not mean the issue
is complete. A runner,
transport or delivery failure is separately classified from the observed condition.
Pending work is saved independently of all of these, not inferred from a color,
exit status, terminal title or an ancestor's successful wait.

## 2. Typed resources, configuration and eligibility

`gates` is a typed resource kind, with `gates.NAME`, `alias.gates.NAME` and
`[exports.gates]` using the existing same-kind public export rules. Names use the
current schema-2 name grammar. References resolve in their defining bundle;
transitive imports remain private unless explicitly re-exported. Canonical manifest
identity, source spans, import/re-export hops and inheritance provenance are retained.
Packaged resources retain embedded bundle version, binary identity and manifest
identity; filesystem resources retain canonical declaring-manifest identity. Both
use the same resource and handler contract. Never search PATH, user directories,
ancestors or issue worktrees for a similarly named gate.

Resource fields:

| Resource | Added fields and rules |
| --- | --- |
| `gates.NAME` | `extends?` same-kind ref; required effective `description`, `parameters`, `handler`, `purpose`, `permissions`, `display`; optional `constraints`, `schedule`, `completion_policy`, `interval`, `timeout`; `receipt` required for completion |
| `workflows.NAME` | `gates` list of optional gate refs; omission inherits, explicit list replaces whole list; default empty |
| `landings.NAME` | `gate` single compatible branch-completion gate ref; required for gate-based branch delivery |

External handlers use `kind = "executable"`, fixed `argv`, required
`protocol = "gate-v1"` and optional trusted `context` (nonsecret JSON-compatible
data) and `brokers` for independently attested capabilities. Packaged bundles
supply pinned artifacts through the same executable contract as filesystem
bundles. The `blockers_satisfied` handler observes only installation-owned
graph changes, with no subprocess or completion authority. Context is minimized per handler and cannot replace
runner-owned identity fields. Permissions declare required capabilities, not grants.

The bundle owns the input schema, defaults, display field definitions, handler,
provider queries/retries and outcome/blocking policy. trk MUST NOT dispatch on gate
name, provider, packaged origin or standard export identity, nor use special
validators for them. Replacing GitHub with GitLab, changing review-thread policy
or selecting different display facts changes trusted bundle resources, not trk.
trk owns generic eligibility/schema validation, pinning/revocation, capability
enforcement, bounded execution, provenance, scheduling, lifecycle and safe rendering.

For target adoption and pre-wait validation a completion handler may declare
a fixed, read-only [resolve-v1 operation](docs/config-schema-2.md#delivery-target-resolvers).
The selected bundle owns target reference syntax, source/destination resolution,
typed input defaults and provider-specific checks. Admission verifies the result
against the run's bound identities. Discovery never executes the resolver, and
resolution grants neither launch authority nor completion evidence.

`purpose` is `completion` or `prerequisite`. Parameters are a small typed map:
`integer` (with bounds), `string` (with byte limit), `duration` (positive, bounded,
checked for overflow), `instant` (RFC3339 with explicit offset), or `script`
(immutable submission); each declares `required`, description and optional typed
`default` where permitted. Script gates require one required script without a
default and only `script:observe` permission. Other defaults are validated and
included in the acceptance snapshot.
Unknown/duplicate inputs, wrong types and violated constraints are errors. Generic
`constraints.exactly_one` is a list of parameter-name groups, each requiring exactly
one supplied/effective value. These rules apply to every gate, not special timer
validation. Discovery and static input validation execute nothing. Only a
declared read-only resolver may inspect external identity before acceptance.

Generic `schedule` may declare `deadline_from = { after = "PARAM", at = "PARAM" }`:
the referenced optional duration/instant parameters must have an exactly-one
constraint; compute one UTC deadline at acceptance using checked arithmetic.
`first = "deadline"` schedules there (past deadlines immediately); otherwise first
check is immediate. `repeat = false` rejects `--every` and rechecks an early pending
observation at the same deadline. These declarative operations are available to
any gate; they are not an expression DSL. Lists, maps, argv, schemas and permissions
inherit or replace whole fields, never merge privileges. Config/imports are trusted
executable policy, not a sandbox; editing them requires separate authorization.

Eligibility is the workflow's explicit optional list **plus** the single gate
contributed by its composition's compatible landing policy. Existing
`[bindings.landing]` keys remain workflow references, matched by defining workflow
identity, not issue type/route/display name. Imported gates are not automatically
available. A local derived workflow has a different identity and needs its own
landing binding. A composition cannot contribute two completion gates to one
workflow. Optional lists cannot smuggle in a second branch completion policy.

| Selected workflow/delivery | Completion gate | Optional standard gates | Restrictions |
| --- | --- | --- | --- |
| Repository change, local landing | `local-merged` | `timer`, `blockers-satisfied` | Actual issue Git branch/worktree required |
| Repository change, GitHub landing | `pr-merged` | `timer`, `blockers-satisfied` | Recorded Git worktree and intended GitHub repository/base/head bound |
| Notes/research/plan | None | `timer`, `blockers-satisfied` | Findings still require explicit completion |
| Service operation / ops | None | `timer`, `blockers-satisfied`; `production-check` only by explicit policy | Production executor/context required |
| Tracker configuration (user or repository) | None | None | Scoped delivery unchanged |
| Unassociated issue | No branch completion | Workflow-compatible prerequisites only | No checkout fallback; a timer needs no Git |

These are the standard defaults. User and repository manifests can explicitly
replace optional lists with compatible custom gates. Eligibility never broadens
role or workflow authority. `production-check` is exported but absent from
every default optional list and disabled without section 7's explicit policy.

Manual waiting is always available for every workflow, including every row above
and configurations with zero eligible gates. Workflow gate lists and executor
permissions control only gated waits; they cannot remove the manual path. Existing
human-action and chat-resume safeguards still apply; availability is not permission
to impersonate a human or continue without a restored claim.

A prerequisite MUST use `on_pass = wake`; a completion gate defaults to `close`
and MAY use `wake` for specifically recorded work after landing. Reject `close`
on a prerequisite rather than silently changing intent. Timers, custom prerequisites,
manual waits and human resume cannot discharge required branch landing. A completion
definition declares a generic `receipt` contract: `bindings` lists required names
from runner-owned context (wait/revision, destination and operation identities);
`evidence` maps names to the same types used for facts; `attestations` lists required
capabilities. A result receipt is `{bindings: {...}, evidence: {...},
attestations: [...]}`: bindings exactly equal accepted context values, evidence
contains non-null typed values, and attestations are runner/broker-issued opaque
references bound to this attempt, policy and evidence digest, never handler-created
claims of authority. Read-capability attestations bind the authenticated observation;
mutation attestations additionally bind the durable operation ledger/stage.
The landing selects that contract, not a gate name or provider. Acceptance pins it.
The runner checks receipt shape, exact bindings and attestation provenance; the
trusted handler verifies provider-specific semantics and supplies their evidence.
Any eligible completion handler must meet the same contract; ordinary display facts
or a bare `satisfied` cannot substitute for a receipt. A receipt discharges only its
accepted operation and destination under the pinned policy. Local merge binds
the verified revision; PR-level completion can accept a changed head (section 5).
Human resume authorizes continuation, not fabrication of a landing receipt. Manual
close retains its existing human policy/authority boundary; gate-based automatic
completion MUST enforce the selected landing contract.

### Worked schema-2 extension

This repository override adds a report prerequisite for the standard `change`
route. Both files are relative to the **primary checkout**; the executable at
`.trk/gates/bin/report-ready` must also be supplied by the trusted bundle, not
an agent input. Queue timing and wake limits belong in the **user** manifest,
not this override.

`<primary>/.trk/config.toml`:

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
```

`<primary>/.trk/gates/bundle.toml` (resolved from the declaring manifest):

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
handler = { kind = "executable", argv = ["./bin/report-ready"], protocol = "gate-v1", context = { report_service = "approved-reports" } }

[gates.report_ready.parameters.report]
type = "string"
required = true
max_bytes = 64
description = "Report ID, not a URL or command"

[gates.report_ready.display]
fields = [{ key = "ready", label = "Ready", type = "boolean" }]
link_hosts = ["reports.example.org"]
```

The standard landings reference `gates.gates.local-merged` and
`gates.gates.pr-merged` through their own `gates` import. Public spellings are
`std.gates.local-merged` and `std.gates.pr-merged`. Re-exported definitions
resolve their internal handler dependencies in the defining bundle.

The custom gate needs no change to trk: the trusted executable parses the versioned
JSON request below, validates report IDs against its read-only API, and returns a
`gate-v1` result: `pending` while generating, `satisfied` when ready, or
`needs_attention` with a bounded diagnostic if cancelled or unauthorized. It MUST
NOT construct a shell command or fetch an agent-supplied URL. The selected role
must already permit the report read.

## 3. Discovery and atomic acceptance

One resolver MUST power issue briefings, `trk gates --issue ID --json`,
and `trk wait` validation. It uses the recorded selected workflow/landing plan,
current compatible trusted policy and actual workspace identity; later config must
not silently replace a live session's selected plan. New sessions can explicitly
select changed policy. Discovery is read-only: no handlers, credential probes,
worktrees or commands are run. It reports configured eligibility separately from
unprobed runtime availability, origin, defaults and disabled/missing prerequisites.

Briefings MUST always offer the reason-only manual path, even when no gate is
eligible, alongside every permitted gate's name, description, required parameter
names/types, continuation restrictions and a concrete CLI example. Show why an
export is disabled; do not advertise it as runnable. Suppose `04kq7` was filed
with `--repo PATH` for the worked local `change` route and has an eligible live
session with a clean recorded issue worktree. Its manual choice is not a gate:

```sh
trk wait 04kq7 --reason "Which report should I inspect?" --json
```

The alternatives below are separate submissions, not a sequence. `--param`
takes `NAME=JSON`; preserve JSON quotes around strings, durations and instants.

| Gate | Required inputs | Example |
| --- | --- | --- |
| `local-merged`: verify and land the accepted issue revision | None | `trk wait 04kq7 --gate local-merged --reason "land verified document" --json` |
| `timer`: resume pending work after a deadline | `after` duration or `at` instant; wait reason | `trk wait 04kq7 --gate timer --param 'after="20m"' --reason "inspect report after cooldown" --on-pass wake --json` |
| `blockers-satisfied`: resume pending work from live incoming edges | Wait reason only | `trk wait 04kq7 --gate blockers-satisfied --reason "Need 0r9wh before continuing" --json` |
| `report-ready`: observe the configured report service | `report` string | `trk wait 04kq7 --gate report-ready --param 'report="rpt-42"' --reason "read report and finish analysis" --on-pass wake --json` |

Short names are accepted only when uniquely eligible; a qualified eligible
reference disambiguates. No fuzzy match, arbitrary definition invocation,
executable path or undeclared code parameter is accepted. The JSON envelope
remains the usual `ok`/`data` or `ok`/`error` shape.
Example discovery projection (origins in full output include existing structured
bundle/field/span/import/export provenance):

```json
{
  "ok": true,
  "data": {
    "issue": "04kq7",
    "workflow": "workflows.repository_change",
    "landing": "landings.local_merge",
    "manual": {"available": true, "example": "trk wait 04kq7 --reason \"Which decision should I wait for?\" --json"},
    "gates": [
      {"name": "timer", "reference": "std.gates.timer", "parameters": {"after": {"type": "duration", "required": false}, "at": {"type": "instant", "required": false}}, "constraints": {"exactly_one": [["after", "at"]]}, "purpose": "prerequisite", "default_on_pass": "wake", "availability": "unprobed"},
      {"name": "report-ready", "reference": "team.gates.report-ready", "parameters": {"report": {"type": "string", "required": true, "max_bytes": 64}}, "purpose": "prerequisite", "default_on_pass": "wake", "availability": "unprobed"},
      {"name": "local-merged", "reference": "std.gates.local-merged", "parameters": {}, "purpose": "completion", "default_on_pass": "close", "availability": "unprobed"}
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
Raw shell wait admission is unsupported. Two gates and unknown parameters are
errors. Every executable wait selects an eligible named gate; reason-only requests
are manual and cannot acquire execution defaults.

For `manual`, reject all gate-only inputs, including `--param`, `--script-file`,
`--every`, `--on-pass` (even `close`), deadline/interval/timeout, continuation,
handler or execution-context overrides. Do not read a script or resolve a handler
for a rejected manual request. Manual snapshots MUST NOT contain gate, definition,
inputs, handler, deadline, interval, schedule, `on_pass`, continuation or result
fields, even as null/default values. They inherit no execution defaults.
Rejected requests leave the claim intact and never run a gate attempt. Neither issue prose
nor pending reasons are template source.

These abbreviated `trk show 04kq7 --json` projections use the shared fields
and explicit `waiting.kind` discriminator. Full snapshots also retain repository
identity, original claim and obligations. See [accepted waits](docs/json.md#accepted-waits).

```json
{
  "ok": true,
  "data": {
    "id": "04kq7",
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
    "id": "04kq7",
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
      "schedule": {"interval_seconds": 300, "timeout_ms": 30000, "next_check_at": "2026-12-05T20:05:00Z"},
      "on_pass": "wake"
    }
  }
}
```

## 4. Handler data, pinning and runner contract

This section applies only to `kind = gated`. A manual wait never constructs a
handler request, attempt or gate result.

### One request/result protocol

All standard and custom handlers receive exactly one UTF-8 JSON request on stdin,
emit exactly one JSON result on stdout and exit 0. `gate-v1` is the wire version;
unsupported versions reject, never fall back to exit-code interpretation.
Requests separate literal agent `inputs`, read-only trusted `context` and
runner-owned `execution`. No input is templated into argv, environment names,
resource paths or shell source; inputs cannot override context or execution.
The following request is abbreviated; the runner supplies the full trusted
checkout and execution fields, not the submitting agent.

```json
{
  "protocol": "gate-v1",
  "inputs": {"report": "rpt-42"},
  "context": {"issue": "04kq7", "workflow": "workflows.repository_change", "landing": "landings.local_merge", "report_service": "approved-reports"},
  "execution": {"issue": "04kq7", "wait_id": "wait-17", "revision": 9, "attempt_id": "attempt-1", "definition_fingerprint": "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef", "started_at": "2026-12-05T20:05:00Z", "timeout_ms": 30000}
}
```

Matching result for the report manifest:

```json
{
  "protocol": "gate-v1",
  "outcome": "satisfied",
  "summary": "rpt-42 ready",
  "primary_link": {"label": "rpt-42", "url": "https://reports.example.org/reports/rpt-42"},
  "facts": {"ready": {"type": "boolean", "value": true}}
}
```

`execution` also carries `accepted_at`, `pending_work`, output limits, recovery
status and capability evidence. `context` binds issue, workflow, landing,
workspace, run, definition fingerprint and any computed deadline. It distinguishes
the stable `repository_id` from `repository` (Git common directory), `git_identity`
and `primary_worktree`. Branch completion additionally pins the actual worktree
and its identity, head, accepted commit, base and verification. Neither a shell's
Git variables nor a later edit to defaults may redirect these bindings. With no
association the repository fields are null; session scratch is not a checkout.
`execution.started_at` supplies runner time. Never put credentials in JSON.
A malicious report value such as `$(touch /tmp/x)` stays JSON text; the trusted
handler rejects it as an invalid ID. Shell syntax has no meaning for normal gates.

| Result member | Generic contract |
| --- | --- |
| `protocol` | Required exact `gate-v1` |
| `outcome` | Required `pending`, `satisfied` or `needs_attention`: respectively reschedule, apply accepted continuation, or bounded failure wake/reopen |
| `summary` | Required bounded plain text; no executable instructions/markup |
| `primary_link` | Optional `{label, url}` validated by the renderer policy below |
| `facts` | Required map, keys declared in pinned `display.fields`; each value has declared `type` and `value` |
| `receipt` | Optional generic contract-bound completion/operation evidence; required for satisfying a landing |

Display field types are `string`, `integer`, `number` (finite), `boolean`,
`instant` (RFC3339) and `link` (`{label,url}`). Values are type-checked, never coerced.
Every declared field must be returned; `value: null` means unknown/unavailable,
not zero, false, empty string, no conflicts or no threads. Optional bounded
`unknown_reason` explains null. Undeclared keys, wrong types, duplicate JSON keys,
missing fields, unknown envelope members or malformed receipts are protocol errors.
Display definitions fix ordered keys, plain-text labels and types, not templates,
HTML, scripts or provider-aware widgets.

The runner records `started_at`, `finished_at` and `last_checked_at = finished_at`
from its own clock for each completed attempt, including failed attempts; a handler
cannot set them. Handler facts may include provider observation instants under
different labels, never impersonate last checked. Before any check, last checked
is unknown. When retaining earlier successful facts after an error, label their
own observation time/staleness separately from the latest attempted check.

Runner errors use `evidence.kind = "runner_error"` with no fabricated handler
payload; `evidence.error = {kind, code, diagnostic}`. `kind = execution` covers
spawn failure, nonzero exit (including 75), signal, timeout, missing/revoked handler
or denied capability; `kind = protocol` covers malformed/oversized/version/schema
invalid results. Both take the bounded failure-wake/reopen path, not pending.
Handler-observed auth/query/verification failures are valid `needs_attention`
observations with diagnostics in the summary/facts; they are not runner errors.
Delivery errors remain lifecycle dispositions, distinct from both variants.

### Trusted artifacts, pinning and bounded capture

Fixed argv requires an explicit executable path, never PATH search. Relative paths
resolve against the canonical owning manifest directory, contained there like
prompt resources; cwd is that origin, not the caller's cwd. Packaged executables
are materialized under `TRK_HOME/checks/artifacts/` by digest and run there,
never from a fallback checkout file. Ordinary handlers receive the resolved
`TRK_HOME`, not managed actor/run/authority or ambient Git context. Other
environment variables may be inherited. No generic `sh -c` adapter exists for
gate inputs.

Acceptance pins definition identity/effective digest, protocol, input/display/
receipt schemas, defaults/constraints/schedule, handler argv and artifact digests,
broker and executor pins, trusted context/capabilities, workflow/landing binding,
verification command and limits. A pinned wrapper does not freeze external
dependencies or its interpreter; these remain part of the trusted deployment.
Before and after execution the runner checks the accepted checkout and reloads
that catalog to detect revocation, not to rebuild the plan. Missing or changed
code, policy or checkout identity fails closed (`handler_revoked` before or
`handler_changed` after execution), never silently running a newer same-named
handler. Inspect the evidence before explicitly accepting a new wait.

The request cap is 128 KiB; stdout and stderr are each limited to 16 KiB.
Terminate over-limit output with a protocol error, never
parse truncated JSON as success. Summary is at most 2 KiB; at most 20 display facts,
each encoded value at most 1 KiB; labels at most 128 UTF-8 bytes and URLs at most
2 KiB, within the total envelope cap. Reject over-limit structured values.
Diagnostics are bounded/truncated with original byte counts and truncation flags.
Identity fields and receipts are validated whole, never silently truncated.
Redact secrets before durable storage; strip terminal controls (including OSC),
unsafe direction controls and nonprinting characters from human-facing text.
Treat stdout/stderr/provider text as untrusted data, never commands or instructions.

### Safe generic rendering

Persist the pinned display schema with sanitized typed facts, summary and links;
CLI, JSON, dashboard and recovery views read these snapshots without executing
handlers or consulting provider APIs. Render fields in manifest order, null as
“unknown”, zero as `0`, false as `false`, and last checked from the runner record.
Use plain escaped text, bounded layout and no raw HTML/Markdown/ANSI interpretation.
Hyperlinks are opt-in renderer output after URL validation, never handler-supplied OSC.
Allow only absolute HTTPS URLs with a normalized hostname in the pinned trusted
`display.link_hosts` allowlist; reject userinfo, control characters (including
encoded controls), malformed escapes and non-HTTPS schemes such as `javascript`,
`data` or `file`. No URL fetching/redirect following occurs to render a link.
Unsafe links are removed, their sanitized labels remain plain text with a warning;
they neither execute nor alter the outcome. Escape labels/URLs for each surface
and use safe external-link attributes in web views. No gate/provider-specific
rendering branch or privileged built-in evidence path is permitted.

Schedule uses the user manifest's `[queue] interval` (default 5m), a declared
gate interval if present, then a per-wait `--every` override where meaningful.
Intervals must be whole seconds. A definition timeout may only lower the user's
`[queue] timeout` (default 10m); no input can raise it. First check is immediate unless
the generic pinned deadline schedule specifies otherwise. Pending schedules from
completion of the last attempt unless the deadline schedule applies; a retry does
not re-accept inputs. All attempts are noninteractive and bounded; no watch command
or handler sleep until a distant deadline. The runner exposes due time, last result,
next check, stalled reason and estimated starts through the existing schedule;
ETAs are not execution or exact-time guarantees. Disabled/down runner means stalled,
not a failed gate or completed issue. Manual waits are excluded from this schedule.

Retain the installation lock, process-group termination and conservative
live/unknown-owner checks. Kill lingering children before releasing attempt
ownership. Crash recovery first establishes that the previous attempt cannot still
run. Durable attempt IDs prevent concurrent execution and applying stale results;
compare wait ID and lifecycle revision before applying any result. Interrupted
attempts have no invented success. Pure observations may retry; mutating handlers
must reconcile a persisted operation receipt before retrying. Production scripts
have the stricter replay rule below. Dry-run executes no handler, script, credential
probe, verification or side effect, and computes no new accepted deadline.

## 5. Standard bundle resource: `pr-merged`

**Description:** observe the intended issue PR until it is merged to its intended
base; report actionable failures without acquiring merge authority.

Sections 5–8 specify standard bundle policy, not core gate-name rules. Each resource
uses section 4 unchanged. Bundles may replace providers, outcome policy, inputs and
display fields, subject to generic authority, landing and security contracts.

- Parameters: required `pr`, positive integer PR number; no repo, base, branch,
  query, script or credential parameters. Default completion disposition `close`;
  optional `wake` records post-landing pending work and uses the existing guard.
- Trusted context: provider/repository identity, intended base, issue head repository
  and branch identity, accepted head revision and selected GitHub landing policy.
  The destination uses primary `origin`'s fetch URL and the head uses the
  issue worktree's push URL. Hosts must match and be allowed by the gate;
  same-host forks are possible. Each observation checks current-head CI.
  Retargeted/replaced head or base identity needs attention. A deleted branch
  after merge requires provider-backed retained identity and merge evidence.
- `completion_policy = "pr_level"` (standard) trusts the human merge of that
  bound PR, including a rewritten head that may no longer contain the fix.
  `"strict_ancestry"` requires the accepted commit or its descendant. Neither
  grants permission to rewrite or merge. Both record accepted and observed OIDs,
  whether the head changed, the policy, merge OID and time.
- Authority: read PR, merge, review-thread and current-head check metadata only.
  Trusted handler policy uses existing provider authentication with minimum
  read scopes. Tracking grants no approval, review submission, CI rerun, push or
  merge permission.
- Defaults: 5m interval and 30s attempt timeout, capped by the user queue timeout.
  Handler retries transient connection/TLS/read failures at most three lookups per
  attempt, two seconds apart within that ceiling. Exhaustion needs attention;
  authentication, permission, not-found or malformed provider response fails
  immediately. Rate hints fit within that same bounded budget.
- Default bundle outcomes: merge to bound base with verified issue head identity
  is satisfied; open with review/CI pending, unresolved threads, approval without
  merge or unknown mergeability is pending. Closed unmerged, conflict, wrong
  destination or failing **current-head** CI needs attention. Old-head failures
  do not poison a new head. Review-thread wake/blocking policy is configurable
  trusted handler policy, NOT a trk rule: a bundle may wake on unresolved threads
  via `needs_attention`, or leave them informational. It must still meet the
  selected landing receipt contract before automatic completion.
- Display: clickable `owner/repo#N`, PR state, mergeability/conflict, current-head
  CI, unresolved review-thread count and runner last checked. Unknown provider
  data is null, never an invented zero/clean state. Persist bound repository/base/
  head/OID evidence and merge commit/time for a satisfied receipt. Keep facts
  bounded by the display schema; do not retain complete provider payloads.

GitHub bundle excerpt (the executable doubles as an independent observation
broker; `context.policy` is interpreted by the bundle):

```toml
schema = 2

[exports.gates]
pr-merged = "gates.pr_merged"

[gates.pr_merged]
description = "Observe the bound PR until merged"
purpose = "completion"
completion_policy = "pr_level"
permissions = ["provider:read"]
interval = "5m"
timeout = "30s"
handler = { kind = "executable", argv = ["./bin/pr-merged"], protocol = "gate-v1", resolver = { args = ["--resolve"], capability = "provider:read" }, brokers = { "provider:read" = { argv = ["./bin/pr-merged", "--observe"] } }, context = { policy = { unresolved_threads = "pending", conflict = "needs_attention", failed_head_ci = "needs_attention" } } }
receipt = { bindings = ["wait_id", "revision", "repository_id", "repository", "base", "head"], evidence = { accepted_oid = "string", head_oid = "string", head_changed = "boolean", completion_policy = "string", merge_oid = "string", merged_at = "instant" }, attestations = ["provider:read"] }

[gates.pr_merged.parameters.pr]
type = "integer"
min = 1
required = true
description = "PR number in the trusted bound repository"

[gates.pr_merged.display]
link_hosts = ["github.com"]
fields = [
  { key = "state", label = "State", type = "string" },
  { key = "mergeability", label = "Mergeability / conflict", type = "string" },
  { key = "head_ci", label = "Current-head CI", type = "string" },
  { key = "unresolved_threads", label = "Unresolved review threads", type = "integer" },
  { key = "accepted_oid", label = "Accepted head", type = "string" },
  { key = "head_oid", label = "Current head", type = "string" },
  { key = "head_changed", label = "Head changed", type = "boolean" },
  { key = "completion_policy", label = "Completion policy", type = "string" },
]
```

The only submitted input is `{"pr":42}`. Read-only `context` supplies
`repository_id`, `repository`, `provider`, `base`, `head`, the accepted revision
and the policy above. Neither user parameters nor handler configuration may
replace trusted identities. A matching pending result has no completion receipt:

```json
{
  "protocol": "gate-v1",
  "outcome": "pending",
  "summary": "Waiting for PR 42 to merge",
  "primary_link": {"label": "owner/repo#42", "url": "https://github.com/owner/repo/pull/42"},
  "facts": {
    "state": {"type": "string", "value": "OPEN"},
    "mergeability": {"type": "string", "value": null, "unknown_reason": "Provider still computing"},
    "head_ci": {"type": "string", "value": "passed at current head abc123"},
    "unresolved_threads": {"type": "integer", "value": 0},
    "accepted_oid": {"type": "string", "value": "abc1230000000000000000000000000000000000"},
    "head_oid": {"type": "string", "value": "abc1230000000000000000000000000000000000"},
    "head_changed": {"type": "boolean", "value": false},
    "completion_policy": {"type": "string", "value": "pr_level"}
  }
}
```

The generic renderer adds runner last checked; no handler timestamp is trusted for
that column. A trusted bundle can change labels, host allowlist and outcome
policy. This bundle's resolver requires supported GitHub origins. The
`provider:read` permission itself implies no particular service or input schema.
A different bundle may use a different resolver, handler and evidence contract;
it cannot redirect a previously accepted wait.

GitHub-composition example (not the worked local route):

```sh
trk wait 8md2x --gate pr-merged --param pr=42 --reason "deliver issue branch through PR 42" --json
```

Example recovery: conflict on base `main` wakes the owner with PR/head/job evidence;
repair under existing branch authority, then accept a new wait on PR 42. A closed
unmerged PR needs an explicit replacement decision/new PR input; do not merge or
switch repositories automatically. An unavailable observer reopens with the query
failure rather than claiming that CI failed.

## 6. Standard bundle resource: `local-merged`

**Description:** reconcile guarded, verified landing of the accepted issue revision
through the existing serialized local delivery policy. This handler mutates Git;
it is not merely an ancestry observer and introduces no secret approval step.

Its generic receipt contract requires the operation ledger attestation and bindings
described in section 2. The capability broker journals/reserves mutations and
attests exact execution/verification/publication evidence; the bundle handler owns
the Git reconciliation algorithm below. trk never selects this algorithm by name.
These operation/receipt primitives are equally available to authorized custom gates.

- Parameters: none. Reject all user path, repo, branch, base and verification inputs.
- Trusted context: canonical primary repository identity, actual recorded issue
  worktree and configured issue branch, accepted clean committed issue revision,
  configured base ref, selected local landing policy, pinned `[run] verify` command
  (possibly empty), Git execution identity and limits. Session scratch or an
  unrelated checkout is not proof of an issue Git worktree.
- Permission: only the selected branch landing authority, issue-worktree integration/
  verification and guarded primary fast-forward. No reset, force push, arbitrary
  checkout switch, automatic stash, unrelated commit or bypass of dirty work.
- Defaults: immediately due, serialized; timeout is 10m or the lower user queue ceiling. Any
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
   verified combined OID while holding the installation queue lock and guarding the ref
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
verification errors. The installation queue serializes landings; external writers
can still cause guarded failure. Crash-safe does not mean unconditional exactly-once
shell verification: verification must be repeat-safe before publication.

```sh
trk wait 04kq7 --gate local-merged --reason "land verified document" --json
```

Recovery: primary dirty state reopens/wakes without touching it. Owner records the
diagnostic and obtains cleanup by its owner, then submits a new wait. Conflict repairs
or additional issue commits require new accepted revision/context; no hidden reset.

## 7. Standard bundle resource: `production-check`

**Description:** evaluate an agent-submitted immutable script against an explicitly
authorized, isolated, read-only production observation context. Its bundle schema
declares code-bearing input using the generic `script` type; any gate requesting
that capability must meet the same security contract. It is not a general shell gate.

The active root manifest declares `gate_execution` as a typed map
keyed by any gate reference, resolved to defining identity. Each entry has `enabled`
(default false for privileged capabilities), `workflows` (explicit eligible refs)
and `context` (operator-provisioned executor profile ID, never script-selected).
Capability checks depend on requested authority, never on a gate's spelling or
standard origin. Profiles are fixed execution policy, not another queue/service.
The operator independently provisions/attests the isolation contract below.
Use the user manifest when it is the sole root, or the primary checkout
manifest when it supplies an overlay. Authorization and `gate_executors`
profiles come from that root, not from imported bundles. For example, these
additions to a standard composition opt ops in **only with** a separately
provisioned `[gate_executors.production-observation-readonly-v1]` profile:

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
override or discovery fallback. This policy entry authorizes the bounded
observation capability, not production operations beyond it.

- Parameters: required `script` of type script; nonblank pending work reason.
  `--script-file FILE` reads up to 16 KiB of UTF-8 script bytes at acceptance,
  stores immutable contents plus SHA-256, and supplies the script parameter. It is
  mutually exclusive with another script submission. A mutable path/URL alone
  is never an accepted script. The file path is not executed later.
- Trusted context: operator-selected executor identity, immutable image/interpreter
  digest, approved production observation dataset/service, audience and read scopes,
  egress policy, limits, audit identity, wait/attempt IDs and script digest. Agent
  cannot select executor, target, credentials, mounts, interpreter or privilege level.
- Defaults: **disabled**, absent from default workflow lists. Enabling requires
  trusted root policy both listing it for an eligible workflow (here ops)
  and binding an operator-selected execution context. Shipping/importing the
  definition grants nothing. Missing, revoked or unverifiable isolation rejects
  admission without releasing claim; later loss produces an execution error, not a
  silent local privileged `sh -c` fallback.
- Disposition: prerequisite, `wake` only; passing means pending operational work can
  continue, never that an operation or issue is complete. Default interval 5m;
  execution wall limit 30s, lowered by the user queue ceiling, output limits from section 4.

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

The fixed operator transport speaks `script-executor-v1`. It and the result
handler receive only a fixed system `PATH`, not `TRK_HOME` or inherited
credentials. The pinned interpreter executes bytes without runner-side
interpolation; the `gate-v1` handler receives `inputs: null`, not the script.
The bundle handler translates its isolated script's exit 0 to `satisfied`, 75 to
`pending` and other exits to `needs_attention`, using `gate-v1` for every result.
This script convention is bundle policy, not the handler wire protocol. Executor
transport/timeout/capability failures are runner execution errors. Malformed broker
data/auth failure is attention, not pending. Declared facts/receipts include script
digest, executor/policy identity and bounded sanitized metrics/exit classification,
never secrets or raw dumps. Script output cannot request extra tools or grant authority.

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

Example ops submission, with no real credential or target in the script:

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

Save those immutable submission bytes as `health-check.sh`, then:

```sh
trk wait 7m2vx --gate production-check --script-file health-check.sh --reason "read the healthy snapshot and record rollout findings" --on-pass wake --json
```

The precondition is trusted ops workflow opt-in and an already selected compliant
executor; the command has no executor/credentials/target options. Pending with two
unhealthy replicas schedules another bounded read. A zero count wakes for findings.
A denied request to a write endpoint or attempt to access host files fails within
the isolation boundary, with sanitized evidence; it cannot mutate production.
An unavailable executor requires operator repair or an explicitly different eligible
wait, never execution on the queue host. An untrusted script can lie about success;
its result is not an independent attestation, merge receipt or authorization.

## 8. Standard bundle resource: `timer`

**Description:** wake for stated pending work at or after one persisted deadline.

The bundle declares generic constraints and scheduling, and a fixed `gate-v1`
handler compares runner-provided current time with the persisted deadline:

```toml
[gates.timer]
description = "Wake for pending work at or after one deadline"
purpose = "prerequisite"
permissions = ["clock:read"]
parameters = { after = { type = "duration", required = false, description = "Positive delay" }, at = { type = "instant", required = false, description = "Absolute RFC3339 deadline" } }
constraints = { exactly_one = [["after", "at"]] }
schedule = { deadline_from = { after = "after", at = "at" }, first = "deadline", repeat = false }
handler = { kind = "executable", argv = ["./bin/deadline"], protocol = "gate-v1" }
display = { fields = [{ key = "accepted_at", label = "Accepted at", type = "instant" }, { key = "deadline", label = "Deadline", type = "instant" }, { key = "observed_at", label = "Observed runner time", type = "instant" }, { key = "pending_work", label = "Pending work", type = "string" }], link_hosts = [] }
```

- Parameters: offer both `after` (positive duration, e.g. `20m`) and `at` (RFC3339
  instant with explicit offset), requiring **exactly one**; nonblank wait reason
  describes pending work. Normalize the instant to UTC. Invalid/overflowing duration,
  missing timezone or both/neither forms reject before claim release. Past absolute
  instants are accepted and immediately due. No branch/path/script parameters.
- Trusted context: acceptance timestamp, one computed UTC `deadline`, wait identity,
  pending work, continuation authorization and pass-wake guard. The installation
  runner uses UTC; this is not a monotonic elapsed-time or exact-time promise.
- Permissions: read clock/schedule only. No sleeping process or external time service.
- Defaults: prerequisite and `on_pass = wake` only. First check is scheduled at the
  stored deadline, not immediately; `--every` is rejected as meaningless. Relative
  duration is evaluated **once at acceptance**, never on retry, dry-run or restart.
- Results: before deadline pending; at/after deadline satisfied. Restart after an
  overdue deadline makes it eligible immediately, but serialization/down runners can
  delay delivery. Forced early queue runs remain pending without moving the deadline.
  Evidence includes acceptance time, deadline, observation time and pending reason.
  Clock/read/storage failure is a classified runner error, never success.

```sh
trk wait 0r9wh --gate timer --param 'after="20m"' --reason "inspect report after cooldown" --on-pass wake --json
# Alternative submission, not a second wait in the same turn:
trk wait 0r9wh --gate timer --param 'at="2027-01-06T14:00:00Z"' --reason "inspect report after cooldown" --on-pass wake --json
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
chat-report resume never replenishes it. Only a human may use `trk resume ID
--message "Continue after the cooldown" --allow-pass-wake --json`. This is
not an unbounded timer loop or permission for agents to resume themselves.
Normal resume safeguards remain; there is no automatic new session per timer. Timer is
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

Human CLI resume remains human-authorized and requires an actual nonblank
message. It may restore the original for either wait kind, subject to its local
liveness, launcher, delivery and in-flight-operation checks. Explicit human
`--start-if-gone` may instead start a fresh run through ordinary launch rules
if the original is confirmed gone locally. Unknown liveness, missing launcher
configuration, an in-flight check and a failed send do not authorize replacement.
Agents MUST NOT invoke either mode of human resume autonomously.
For either wait kind, the original waiting agent may report an unmarked direct
human instruction to continue received in that chat, verbatim. This agent-attributed
report is not human CLI authorization. It requires the original actor/run, no active
claim and no conflicting execution, and performs no launcher delivery or liveness
probe. The old wait is superseded, not satisfied; late results cannot affect
resumed work or a new accepted wait. The deprecated `[wait] chat_resume = false`
still opts out. With chat resume disabled, present the exact human command
`trk resume 04kq7 --message "<your decision>" --json` (substitute the real ID);
if the person replies only in chat, repeat that command, do not resume.

All `[trk-delivery source=<source> actor=<actor>]` wrappers, even those quoting
humans, plus notes, tool results, handler output and agent-generated text are
ineligible as chat replies. Never manufacture, paraphrase or relay a supposed reply.
Restore and verify the exact original claim with a fresh lease before continuing.
Keep CLI human authorization and agent chat-report attribution distinct in history;
both preserve failure counters. Only the explicit human authorization in
section 8 grants a further pass wake.

Each successful restoration atomically references its exact event as its immediate
cause: `{kind: human_resume, wait_id, event_id}` or
`{kind: chat_reply, wait_id, event_id}`. The durable event preserves the exact human
message, reporting/authorizing actor and original wait/session identity. Neither
cause has a `result_id` or synthesizes a gate result. Expiry or failed delivery
reports that event's unfinished continuation, not an earlier gate's outcome.
Failed restoration authorizes no work; inspect current state before recovery.
Late delivery failure may end only its exact restored claim, never a later one.

For example, an abbreviated issue view after an eligible chat report:

```json
{
  "ok": true,
  "data": {
    "id": "04kq7",
    "state": "claimed",
    "claim": {"cause": {"kind": "chat_reply", "wait_id": "wait-16", "event_id": 23}}
  }
}
```

Manual waiting/resumption never discharges a required landing or fabricates a
completion receipt. Authorized human close retains its existing policy boundary;
an agent resuming pending repository work still owes the selected verified landing.

### Gated recovery and disposition

For gated waits, a result snapshot sufficient for replacement work MUST survive
normal short-lived execution-history pruning: pinned definition/handler/display
identity, bound nonsecret inputs/context, typed facts, safe links, runner timestamps,
outcome or distinct execution/protocol error, evidence/truncation, pending reason,
intended continuation, actual disposition, wake diagnostic and supported next action.
Script contents use their access-controlled immutable artifact/digest, not secrets in notes.
No old terminal is required to read this handoff or distinguish a condition failure
from lost delivery. Reading recovery data never executes a handler.

Abbreviated issue view after `report-ready` satisfied and delivery succeeded.
The accepted snapshot identifies the gate, pending work and checkout; the
observation and delivery are distinct from the claim's immediate cause:

```json
{
  "ok": true,
  "data": {
    "id": "04kq7",
    "gate_result": {
      "wait_id": "wait-17",
      "result_id": "result-19",
      "attempt_id": "attempt-1",
      "accepted": {"gate": "team.gates.report-ready", "pending_work": "read report and finish analysis"},
      "evidence": {
        "kind": "observation",
        "observation": {
          "outcome": "satisfied",
          "summary": "rpt-42 ready",
          "primary_link": {"label": "rpt-42", "url": "https://reports.example.org/reports/rpt-42"},
          "facts": {"ready": {"type": "boolean", "value": true}}
        }
      },
      "last_checked_at": "2026-12-05T20:05:01Z",
      "wake": {"status": "delivered"}
    },
    "claim": {"cause": {"kind": "gate_result", "wait_id": "wait-17", "result_id": "result-19"}}
  }
}
```

A pass wake consumes the independent session guard but not failure `wake_count`,
even with `max_wakes = 0`. A needs-attention or runner-error wake increments the
failure counter at claim restoration or replacement reservation, including failed
delivery or launch after admission. New waits and automatic replacements preserve
both budgets. The queue prefers same-session delivery; `[queue] start_if_gone`
(default `true`) permits a tracked replacement only for a confirmed-gone local
original. The replacement consumes the exact wait/result in the launch admission
transaction, retains the recorded repository or null, reuses the issue worktree
when present, respects worker scope and capacity, and receives a queue-attributed
briefing. An identically named launcher in another checkout is not a substitute.
Unknown liveness, missing configuration and failed
delivery do not authorize a replacement. At the cap or without an eligible path,
reopen with evidence; an uncertain launch retains ownership to prevent duplicates.
The gate protocol itself requires no terminal or Rex, and completion can run
headlessly.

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

## 10. Catalog rationale and upgrade boundary

The standard bundle exports `pr-merged`, `local-merged`, `timer`,
`production-check` and `blockers-satisfied`. Human input uses the explicit
`manual` wait kind. The [blocker prerequisite](docs/waiting-and-queue.md#resume-after-blockers-finish)
observes the existing dependency graph without polling or maintaining a second
list. All five gates use the same evidence and delivery safeguards.
PR review, CI and mergeability are states of the PR handler, not separate chained gates.

Only explicit `manual` and `gated` accepted payloads are supported. There is no
legacy-shell admission, execution path or legacy-record link in accepted waits.
Old shell-wait evidence MUST be refused at the database upgrade boundary, never
converted to manual (even if stopped, held or empty-looking), parsed into inferred
gates or executed by migration. The refusal must preserve database contents.

Back up the installation before upgrading. **Historical project migration**
is a separate offline import, never a queue startup or an in-place upgrade.
Quiesce runners and workers, resolve executable waits and interrupted publication
under the compatible old binary, and preserve evidence and complete backups.
Imported history grants no replay or process authority. A human activates the
verified candidate and explicitly re-enables automation. See
[Install and upgrade](docs/install-upgrade.md) for cutover and guarded recovery.
Do not clear database rows or rewrite history to bypass a refusal. Unknown live
execution ownership remains conservative; a new process must not take over an
uncertain runner or process group.

New waits use the normal authorized lifecycle. Discover an eligible named gate
and submit typed inputs under a legitimate claim or guarded human continuation.
When no gate safely represents the work, accept a new manual decision wait.
Manual availability does not depend on any handler or provider. Custom
gates remain first-class through the same catalog, eligibility, executable
protocol and evidence contracts as the standard resources. No command-text
matching, hardcoded gate-name dispatch or automatic authority conversion is allowed.

## 11. Testable acceptance scenarios for implementation

These are behavioral requirements, not a report of test results.

| Scenario | Required observation |
| --- | --- |
| Import without activation | Importing all four exports adds no eligible gates, routes, privileges or executions |
| One installation | From an unrelated checkout, a single pass serializes two repositories' landings using their own accepted bases, verification, worktrees and repository-bound receipts. A later settings change cannot retarget either wait. |
| Independent session | A timer on unassociated work uses its own scratch workspace and run, null checkout fields and no Git lookup, even inside another checkout. |
| Workflow eligibility | Local change exposes local completion plus optional timer; GitHub change exposes PR completion; notes/ops get no landing; no actual worktree refuses local merge |
| Shared discovery | Briefing and `gates --issue` show the same always-available manual path plus eligible gates with descriptions, typed inputs, origin and commands; zero eligible gates still shows reason-only manual admission |
| Bad requests | Wrong gate, two gates, gate plus shell condition, unknown/wrong/duplicate inputs, path to local merge, timer both/neither forms and prerequisite close all fail with original claim intact |
| PR pass/pending | Default bundle: correct PR merged to intended base satisfies with receipt; review/CI pending, unknown mergeability or approved-but-open retries; only `pr` is an input, repo/base/head remain trusted context |
| PR failures and policy | Default bundle: closed-unmerged, wrong repo/base/head, conflict and failing current-head CI need attention; old-head failure ignored; auth fails immediately, three transient lookups exhaust to attention; changing unresolved-thread policy to attention changes wake behavior without core changes |
| Local landing | Integrate current base, verify combined result and guarded fast-forward; empty verify still lands; verify 75 fails; conflict/dirty primary leaves primary unchanged |
| Concurrent local writer | Base advances or primary dirties during verification: guarded publication refuses, reverify current combined result before any later publish; no overwrite/reset |
| Local crash | Crash after publish before ack reconciles exact stored OID/receipt; changed issue branch cannot land unrelated revision; ambiguous receipt needs inspection |
| Disabled production | Export/import alone cannot submit; missing or noncompliant executor rejects before release; revoked executor after acceptance fails closed without local fallback |
| Production code boundary | Script metacharacters are transported unchanged as immutable data; attempts to select target, read host files, fetch credentials or mutate production are denied by executor/broker, not string filtering |
| Production results/replay | Bundle maps script 75/0/error into gate-v1 pending/satisfied/attention; runner timeout stays execution error; lost attempt queries receipt only; expired claim never replays script; dry-run runs nothing |
| Timer acceptance | Relative `20m` computes one UTC deadline; timezone normalization and past absolute time work; invalid/overflow duration rejects; forced early run does not move deadline |
| Timer restart and guard | Restart overdue wakes once at/after original deadline; subsequent timer refused after guard consumption; explicit human one-shot authorization permits exactly one more, never auto-renews |
| Uniform executable protocol | Standard and unknown custom handlers use fixed origin/argv, separate inputs/context/execution and gate-v1 JSON; shell metacharacters never execute; handler exit 75 is execution error, not pending; missing/changed artifacts, invalid output and caps fail distinctly |
| Crash/ownership | Two runners cannot execute same attempt; unknown/live previous process group prevents takeover; stale lifecycle result is skipped without touching later claim |
| Same-gate causality | A passes and wakes; B with identical gate/inputs fails and wakes; B lease expiry or delivery failure names B/result B, never ancestral A; repeated B waits have distinct IDs |
| Human-resume causality | Human CLI resume between gate wakes records exact human authorization/event/message; eligible manual chat resume records the agent's verbatim report as a distinct cause; expiry/delivery failure identifies that event, never an ancestral gate result; neither bypasses the guard |
| Independent counters | Failure wake increments budget; pass wake does not; replacement waits preserve both; cap/unavailable delivery reopens with exact evidence/pending work, not successful completion |
| Headless recovery | Read failure, outcome, disposition, pending reason and supported next action without old terminal; never run code to reconstruct the handoff |
| Manual acceptance and JSON | Reason-only CLI atomically releases claim into `waiting.kind = manual` with shared ID/revision/reason; gated CLI emits `kind = gated` and its required payload; absent/unknown kind or mixed payload is rejected |
| Manual invalid inputs | Each gate-only input (`--param`, `--script-file`, `--every`, `--on-pass close`/`wake`, deadline, interval, timeout, continuation, handler/context) rejects with original claim intact, no file read or execution; no gate defaults leak into manual JSON |
| Manual inactivity | Advance clock, restart, force queue run and dry-run: no attempts, polling, gate result, automatic wake/close, deadline or next check for manual; unavailable gates/runner cannot disable manual admission |
| Human continuation | Authorized human CLI resume and eligible same-session chat replies restore either wait kind; disabled chat reports, stale or foreign attempts, marked deliveries, notes/send/tool/handler text never restore a claim |
| Human-directed restoration and landing | Claim references exact human-resume/chat-reply event with verbatim message and distinct attribution, never `result_id`; restoration failure grants no claim; expired restoration names pending human work; required branch landing remains owed |
| Manual replacement | Authorized manual→gated and gated→manual replacements get new IDs/revisions and preserve prior snapshots/counters/guard; in-flight mutating attempt blocks replacement until reconciled |
| Upgrade boundary | Old shell-wait evidence is refused without database writes, conversion or execution; manual/gated payloads are explicit and no compatibility runtime remains |
| Unchanged-binary extension qualification | Record binary digest; activate a previously unknown gate with new typed inputs and display schema; discover inputs in briefing and JSON, accept wait, run through the queue, persist result, restart/prune transient history, then render its primary/fact links and typed facts in CLI/JSON/dashboard/recovery without handler execution or provider lookup on reads; digest unchanged, no name registration or special validator |
| Bundle-only replacement | With that same binary, replace a custom provider, query/handler artifact, blocking policy and displayed fields/labels/host allowlist through a compatible trusted bundle; explicitly accept a new wait, discover/run/persist/render changed behavior; old wait stays pinned or refuses changed artifacts, never silently upgrades |
| Generic display and safety | Both standard and custom results render declared ordered facts, clickable safe primary/fact links and runner last checked; null remains unknown while 0/false remain real values; reject wrong/undeclared/missing facts, malformed/oversized JSON, duplicate keys and unsupported versions as protocol errors; redact secrets/controls and truncate bounded diagnostics; malicious URL schemes/userinfo/encoded controls and injected markup/OSC never execute or become links |
| Distinct observations/errors | Pending/attention/satisfied are handler observations; spawn/nonzero/signal/timeout/revocation are execution errors, invalid result is protocol error, delivery failure is disposition; preserve exact cause/time; latest failed check never makes older facts appear fresh |
| Generic scheduling/receipts/capabilities | A differently named custom resource can use exactly-one/deadline scheduling, immutable script isolation and operation-ledger receipts under the same capability rules; neither standard spelling nor packaged origin bypasses constraints, revocation, required landing bindings or replay reconciliation |

Implementation must add tests at the resolver, acceptance transaction, runner and
claim-recovery boundaries, including controlled clocks and fault injection around
publish/ack and restore/delivery. This document's delivery changes no implementation.
