# CLI JSON and exit protocol

Use `--json` for scripts. It is shorthand for `--format json` and takes precedence
if both options are present. `--format pretty|json|jsonl` can also be set through
`TRK_FORMAT`; without either option, stdout being a terminal selects pretty,
otherwise JSON. JSON and JSONL do not contain ANSI styling. Issue mutation
receipts and `--full` are presentation choices; neither changes the JSON result.

This chapter covers ordinary CLI command results, not every invocation with
`--json`. These paths do not produce the success envelope:

- `trk dashboard` opens the [web dashboard](dashboard.md) in an interactive
  terminal. `--no-open` and `--tailscale` select the dashboard even with
  redirected stdout and print a URL, not JSON. Use `trk dashboard --json`
  for a snapshot.
- `trk graph` writes raw SVG to stdout, or writes the image to `-o PATH`
  with empty stdout. Graph rendering diagnostics go to stderr.
- `trk queue run --watch` prints human-readable progress lines as conditions
  finish, even with a JSON format selected. Use a single `trk queue run --json`
  pass for machine-readable results, or `trk dashboard --json` for bounded,
  persisted execution history.
- `trk queue log --json` writes raw log text to stdout, with or without
  `--follow`; it does not wrap that text in JSON. Without `--follow`, a missing
  or empty log succeeds with empty stdout.
- Argument-parser errors and help/version output occur before JSON rendering;
  see [errors and process exits](#errors-and-process-exits).

## Envelope and version

An ordinary successful `--json` command writes one JSON document to stdout:

```json
{
  "ok": true,
  "schema_version": 14,
  "data": [
    {"id": "00001", "state": "open", "type": "research", "repository": null}
  ]
}
```

This example could be produced by
`trk list 'repo=none' --fields id,state,type,repository --json`. The current output schema version is
**14**, as defined by the checked-in `trk_core::SCHEMA_VERSION` used by the renderer,
independent of the installed binary's version or SQLite migration version. Within
an output schema version, keys are only added; removing or
renaming keys requires a version bump. Version 3 replaced the old issue `agent`
field with required `type`; version 4 removed issue `project` and `repo` under
the former one-project-per-database model. Version 5 simplifies note objects to the fields
listed below. Version 6 renames waiting and queue fields; see the
[migration reference](#schema-6-migration). Version 7 makes `show` concise by
default; use `trk show ID --verbose --json` for the previous detailed issue
representation, including content origins, routing provenance and recorded plans.
Version 8 introduced explicit accepted waiting snapshots. Version 9 supports only
`manual` and `gated` waits, removing shell-wait payloads and command projections.
Manual waits omit gate and execution fields. Old shell-wait evidence is refused
at the upgrade boundary, never converted or executed. Version 10 makes `trk run`
return compact receipts by default, including preview, preparation and batch
results; `--full` preserves its previous full output shapes. Stored launch-plan
snapshots are unchanged. Version 11 removes `prefix` from installation receipts
and `whoami` data and drops the `ambiguous_id` error: only exact, case-sensitive
issue IDs resolve. Version 12 uses `whoami.data.home` in place of `dir` and
`user_dir`, removes `whoami.data.root`, exposes repository context separately from issue IDs, and replaces
qualified `show` with explicit [import lookup](issues.md#historical-issue-references).
Version 13 replaces the runner's single current issue, start and timeout fields
with `running[]`. `queue schedule` also returns an array for `running`, even
when empty. Queued conditions no longer claim a serial position or start ETA.
Version 14 adds `scheduler` and gated `waiting.admission`. Schedule groups
now project scheduling data only, not full accepted handlers and observations.
Use `show ID` for the waiting reason and evidence.
The public envelope version is independent of database schema and configuration
grammar versions.
The [machine-readable schema](schema/cli-v14.schema.json) validates the envelope.
Use its named `$defs` separately for command data: for example, `issue` for a
full issue's identity and association, `dashboard` for a snapshot, `whoami`
for installation context and `fields` for a filing contract. Projections can
omit keys and do not necessarily match a full object.
See the [upgrade boundary](waiting-and-queue.md#upgrade-boundary).

`fields` returns `type`, `repository` (a **policy string**: `required`, `optional`
or `forbidden`) and ordered `fields`. `trk fields --type TYPE --verbose --json`
adds `origin`, including `origin.repository.value`, `compatibility_default` and
ordered `origins` (empty for the compatibility default of `required`). Explicit
discovery does not require the type to be fileable in this context.
`whoami` reports the selected `default_type` (empty string if unavailable)
and `default_type_without_repository` (null if unavailable).
Verbose `fields`, ordinary `whoami` and `agent check` expose `context.repository_root`
(null for the user context), `manifests` in precedence order, `composition`,
`default_type`, `selected` route/workspace/landing and `settings` source chains.
Pass `--repo PATH` to inspect a checkout without associating an issue. This
selects the primary checkout's automatically trusted `.trk/config.toml` when
present. No registration or trust prompt is involved.
Consumers should tolerate additional keys, test `ok`, and handle optional fields
rather than infer success from the data shape.


Treat issue IDs as exact, case-sensitive strings, preserving leading zeroes.
New repository issues have a slug and hyphen before the random part; independent
issues have just the random part. Do not infer the checkout from the slug or send
the `#` used for [prose mentions](#prose-mention-metadata).
The `repository` field on full issue objects and `dashboard.data.issues` rows
is null for unassociated issues; otherwise it contains `id`, `primary_root`,
`git_common_dir`, `git_identity`, and nullable `label` and `unavailable_since`.
These are also the checkout objects returned by `repo list` and `repo move`.
Treat `id` and `git_identity` as opaque strings. Inventory reads report stored
metadata, not a live filesystem probe. Relocation preserves `id`; it does not
change old issue events, runs or accepted waits.

`trk whoami --json` reports the absolute tracker home in `data.home`
(`~/.trk` by default, or `TRK_HOME`). `data.db` is the installation's database
path. `data.repository` is null without `--repo`, even when invoked inside Git.
`trk whoami --repo PATH --json` returns the selected checkout in the same
object shape, but its `id` is null if the checkout is not recorded. This is
distinct from an issue with `repository: null`.

Use `trk whoami --compact --json` for routine identity checks. It uses the
same JSON envelope and returns only `version`, `actor`, `home`, `repository`,
`db`, and `skill` in `data`. `--repo PATH` has the same meaning in both forms.
Omit `--compact` for configuration provenance and queue diagnostics; the
default response is unchanged. For assigned work, still use `trk show` to
verify the current claim, run, and authority generation.

`create` without `--repo PATH` files unassociated work. For associated work
the `create` event includes `payload.repository_id`. `edit` preserves the
association unless given `--repo PATH` or `--clear-repo`. A change produces
one attributed `set` event: `payload.changes.repository_id` contains `from`
and `to` (opaque IDs or null) and `origin` for the destination type. Type and
answer changes appear in the same event. Use `fields --verbose` in the target
context to inspect that contract before editing.

`repo move` records a separate installation-wide `set` event with null
`issue_id`; `payload.repository_move` contains `id`, `from` and `to`. Each
endpoint records `primary_root`, `git_common_dir` and `git_identity`.

`whoami` and `install` also expose `install_source`. Its `status` is `unknown`
when `install-source.json` is missing from the tracker home, `available` with a `source`, or
`unavailable` with a nullable `source` and a diagnostic `reason`.
Source objects have `kind: "bundle"` with `name: "builtin:standard@1"` and
`composition: "local"` or `"github"`; `kind: "manifest"` with an absolute `path`
and `composition`; or `kind: "shared"` for `--minimal`.
Availability describes access to the recorded source, not whether installed
files match it. A missing manifest is not replaced by the standard bundle.
Unreadable or invalid metadata (including old source kinds) is unavailable with
a null source; an unsupported metadata version retains its parsed source.
Reads neither infer provenance from configuration nor migrate metadata.
Failed setup does not publish a new record.

The type of `data` depends on the command:

| Command/result | JSON `data` |
| --- | --- |
| `install` (ordinary setup) | `home`, `dir` (same path), `db`, `db_created`, file lists `written`, `kept` and `differ`, nullable `detected`, `install_source`, `skill` and `warnings`. Use `home` for both `install` and `whoami`. |
| `whoami [--repo PATH]` | Installation, actor (possibly null), checkout or null, catalog context, issue counts and queue state. Counts and queue are installation-wide even with a selector. |
| `create`, `edit`, `claim`, `release`, `close`, `wait`, `reopen` | One issue object. A filing preview does not reserve IDs. `create --run` returns a run receipt instead; if launch fails, `error.issue` identifies the saved issue. |
| `note ID` | `{seq}` identifying the new note event. |
| `list`, `ready` | Installation-wide issue array, or projected objects with `--fields`. `--repo PATH` and `repo=none` restrict rows, not `deps` or `derived.blocked_by`. Empty results are `[]`. |
| `repo list` | Array of recorded checkout objects ordered by `primary_root`, including checkouts that are no longer present on disk. |
| `repo move OLD_PATH NEW_PATH` | Updated checkout object with the original repository ID. |
| `show <ID>` | One issue object from the selected installation. No import mapping is consulted. `path:ID` returns `bad_args` with a `trk import lookup OLD_ID --source TOKEN` hint. |
| `show <ID> <ID>...` | Array of issue objects. |
| `import plan SOURCE... --output DIR` | Same object as `DIR/plan.json`: `format`, `status` (`review` or `inspection_only`), `destination`, `sources`, `legacy_binaries`, `archive_digest`, optional `publication_review`, `blockers`, `decisions`, `actions`, `dependencies`, `references`, `ambiguous_issues` (old ID to candidate tokens), `mappings`. Inspect `status` even on success. `DIR/mappings.json` is the `mappings` object keyed by source token, entity kind and exact old string key. See [offline planning](install-upgrade.md#planning-an-offline-import). |
| `import apply PLAN`, `import verify PLAN`, `import activate PLAN`, `import rollback PLAN`, `import keep PLAN` | `status` (`applied`, `verified`, `activated`, `already_imported`, `rolled_back` or `kept`), absolute `plan`, `destination` home, `build` and `mappings` paths. Apply builds a private candidate only. Activation and recovery are human-only. Rollback after writes returns `invalid_state` with `backup` and leaves maintenance in effect. See [recovery](install-upgrade.md#interrupted-activation-and-rollback). |
| `import lookup OLD_ID [--source TOKEN]` | One `{source, old_id, id}` object, all strings, from the immutable import ledger in the selected installation. |
| `fields [--repo PATH] [--type TYPE] [--verbose]` | Selected `type`, `repository` policy and ordered required `fields` (possibly `[]`); `--verbose` adds catalog `origin` and `context`. |
| `log [ID]` | Array of timeline events, including notes, in sequence order; without ID, all installation events including epic, checkout relocation and queue-setting changes with null `issue_id`. |
| `observe ID --timeout DURATION [--observer ID]` | Read-only observation: `issue`, `tracker` (database path), `revision`, `close_reason: "done"` and `observed_at`. `invalid_state` with `error.outcome` distinguishes `abandoned`, `timeout`, `cancelled` and `tracker_changed`. |
| `epic create`, `epic edit`, `epic rename`, `epic archive` | Epic object: `name`, `description`, `created_by`, `created_at`, `archived_at`, `issue_count` (members in all states). |
| `epic list [--all] [--repo PATH] [QUERY]` | Array of epic objects; active by default. With a member filter, only matching epics appear and `issue_count` counts matching members. |
| `tag list` | Array of `{name, description}` objects from the user catalog in stable name order, with literal description text. An empty catalog is `[]`. |
| `queue` / `queue list` | Object with waiting `issues`, `queue`, legacy `queue_runner`, and nullable `lock`. |
| `gates --issue ID` | Each eligible gate includes `requirements` (`locks`, `locks_defaulted`, nullable `pool`), `concurrency`, nullable `pool_capacity`, and a `disabled_reason` for missing bindings. |
| `queue schedule` | Object with `at`, `runner`, `scheduler`, `running`, `queued`, `scheduled`, and `stalled`; see below. |
| `queue locks` | Object with `at`, `runner` and `scheduler`. |
| `queue run` (one pass) | Object with `busy`, `results`, and optional `holder` or `gc`; see below. |
| `worker tick NAME` | Object with `worker`, `query`, `decision`, `slots`, `occupied` (before dispatch), `available`, `occupied_after`, `dry_run`, outstanding `attempts`, and ordered `results` (`issue`, `status`, and applicable `data`/`error`). Preview decisions are `preview`, `full`, `no_match`, or `view_limit`; preview results contain IDs, not launch specs. See [named workers](sessions.md#named-workers). |
| `worker start NAME...` | Object with enabled `workers` settings and `supervisor_pid` (local server coordinator). If admitted before shutdown, `deferred: true` and `supervisor_pid: null` mean intent is saved for the next server start; no worker dispatch starts in the draining instance. Human-only, idempotent; queue intent is unchanged. |
| `worker stop NAME...` / `worker stop --all` | Object with disabled `workers` settings; active sessions and queue intent are unchanged. Human-only, idempotent. `--all` selects enabled workers, including removed definitions, in name order; none yields `workers: []`. |
| `worker list` | Object with `workers` (the WorkerStatus array described below) and independent `queue` state. Empty results have `workers: []`. |
| `worker status NAME` | One WorkerStatus object plus `queue`; an entirely unknown name returns `not_found`. |
| `run [ID]`, including `--dry-run` and `--print` | Compact receipt by default; `--full` returns the previous full redacted output. Batches wrap each result as described below. |
| `sessions` | Array of active or waiting agent sessions, with `issue` (ID), claim fields, state, liveness, `claim_authority` and nullable managed-run `diagnostics`. |
| `runs <ID>` | Array of flattened durable run records plus independent `terminal_presence`, `harness_ready`, `claim_authority`, `waiting`, `delivery`, and `recovery` diagnostics; see below. |
| `attach <ID> [--run <full-run-id>]` | Attach result including `run_id` for a managed run and the selected `terminal`. Explicit run IDs must belong to the issue; attach does not restore authority or deliver input. |
| Other commands | The command's typed object/array. Even commands silent in pretty mode can return JSON data. |
| Native Rex `send` | Launcher delivery only, as for legacy terminal launchers. An explicit paste and Enter target the pinned endpoint/block. No harness conversation identity, acknowledgement or completion is implied. |
| Human `resume` | `outcome` is `resumed` for original-session restoration (`delivered: true` means launcher delivery only), `replacement_started` for a fresh tracked launch with the instructions in its starting briefing, or `queued` for deferred admission. See [Human-authorized resume](waiting-and-queue.md#human-authorized-resume). |
| `resume --chat-reply` | Like human resume, `outcome: "queued"` means `delivered: false` and no restored authority. Unlike human resume, immediate chat restoration needs no send and chat cannot authorize a replacement. |
| `dashboard [--repo PATH]` | Snapshot with nonclosed `issues`, `repositories`, `repository_filter`, counts, activity, workers, runner status and recent `condition_runs`; see below. |

An import source token is an exact, opaque label from an import report, not a
filesystem path or checkout basename. Without `--source`, lookup succeeds only
when exactly one mapping matches. Multiple matches return `ambiguous_reference`
(exit 2) with `error.old_id` and `error.candidates`, an array of `{source, old_id, id}` objects.
No match returns `not_found` (exit 3), without falling back to canonical issue
lookup or opening another database.

### Prose mention metadata

`trk show ID --mentions --json` adds a `mentions` object without changing
stored text. `description` is an array, `answers` maps field names to arrays
(only fields with candidates), and `notes` is an array of `{seq, mentions}`
objects (only included notes with candidates, respecting `--with`). Each item
is `{start, end, id, resolved}`: `start` and `end` are half-open UTF-8 byte
offsets into the original text, including the `#`, and `resolved` is a boolean.
Unknown IDs remain unchanged and are marked `resolved: false`.

Historical `path:ID` candidates additionally include `text` (the original
token). A resolved `id` is the destination issue ID; on failure `id` is the
old key and `error` explains the missing or ambiguous mapping. Only navigate
when `resolved` is true. The originating import source maps each exact
qualifier to its target source token (`source_path` in the ledger); `.` and
`./` refer to that origin. Neither cwd nor a checkout basename selects a
source. A mention never creates an edge, backlink or artifact link.

### Other result conventions

Native OMP, Claude, Codex and pi on Rex and legacy launchers use terminal
delivery, without inbox receipts. Historical pi-host runs, messages and receipts
remain readable, but the removed runtime cannot launch, restore or accept input.
Inspect them under `trk runs ID --json` → `data[].delivery.inbox`. Each row
retains message and run IDs, generation, source, actor, text, state, timestamps
and reason; a staged row can have a null `grant`. Historical sessions retain
their recorded delivery path and are never redirected to terminal delivery.

`--fields` changes object keys as well as pretty table columns. Saved views can
also supply fields. For example, `--fields id,claimed-by,ready` emits exactly
those keys, using `null` where the selected value is unavailable. Field aliases
include `status` → `state`, `reason` → `close_reason`, `created`/`updated`/`closed`
→ their `_at` timestamps, `claimed-by` → `claim.actor`, `lease` →
`claim.lease_until`, `ready`/`due`/`blocked-by` → the corresponding `derived`
fields, and `next-run` → `waiting.next_run_at`. The removed `condition`
projection has no replacement alias; read `waiting.gate` in JSON.
See [queries](queries.md) for filtering and [configuration](configuration.md) for views.

### Worker read models and tick results

`worker list.data.workers` and `dashboard.data.workers` contain identical
WorkerStatus rows; `worker status NAME.data` is the same row plus `queue`.
The union includes installation definitions, persisted worker settings and outstanding
ownership, so removing configuration does not hide a session's capacity.
`--repo PATH` restricts worker commands to one checkout and includes that
checkout's inactive definitions. `worker` and `name` use `NAME` for installation
workers and `repo:REPOSITORY_ID:NAME` for local workers. The qualified identity
also appears on attempts, runs and destinations, and is accepted instead of
`NAME --repo PATH`. An unused checkout shows `repo:unregistered:NAME` on
inspection only. `available` respects both the worker and installation limits.

| WorkerStatus fields | Meaning |
| --- | --- |
| `name`, `worker` | Worker name; `name` retains the persisted setting's identity. |
| `configured`, `query`, `slots` | Definition presence, query and capacity. Query and slots are null without a definition. |
| `enabled`, `set_by`, `set_at` | Persisted opt-in and attribution; attribution is null before the first change. |
| `intent` | `configured` before opt-in, `paused` when explicitly disabled, `enabled` when opted in, or `unconfigured` without a definition. |
| `status` | Observed `disabled`, `down`, `running`, `backoff`, `conflict` (legacy supervisor still owns admissions), or `unconfigured`; intent and liveness are separate. |
| `owned`, `attempts` | Outstanding ownership, including waiting sessions. Each attempt reports issue `state`, operator `diagnostic` and boolean `occupies_slot`. An early wait retains its slot until launch confirmation. Optional `resumption_failure` records a queued admission failure and its `next_retry_at`, independently of worker enablement. |
| `occupied`, `available` | Slots in use, and capacity for fresh launches after worker and installation limits and eligible resumptions. Idle waits do not count; uncertain launches do. |
| `resumptions` | Queued issue IDs, including pending replacements whose original attempt ended. These requests use no slot before admission. |
| `selection` | Read-only automatic selection. `issues` are ordered IDs and `error` is null or the query diagnostic. If a matching issue is deferred after release, `release_backoff` gives the first deferred `issue` and its `retry_at`. When backoff leaves nothing to admit, `decision` is `release_backoff`, not `no_match`. |
| `last_dispatch` | Null before a real dispatch; otherwise `{at, decision, results}` retaining compact ordered `{issue, status, error}` outcomes (error is null on success), without launch data or briefings. Reads and dry-run do not overwrite it. |
| `last_failure`, `supervisor`, `log_path`, `next_action` | Durable failure/retry details, live local server coordinator or null (independent of `queue.supervisor`), diagnostic log path, and operator recovery guidance. |

List, status and dashboard worker reads do not migrate the database, expire claims,
recover reservations or launch anything. Invalid selectors are reported in the row
instead of hiding other workers. The accompanying `queue` object retains its
independent intent and lifecycle.

`worker tick NAME` reports capacity before selection in `occupied` and `available`,
and outstanding capacity after dispatch in `occupied_after`. `attempts` contains
only outstanding attempts, each with `id`, `worker`, `issue`, `actor`, `claim`,
`phase`, `pid`, `host`, `created_at`, issue `state`, `occupies_slot`, and a human-readable `diagnostic`. Phases are
`reserved` (before external launch), `launching` (launch may have occurred), and
`started` (launch confirmed). An interrupted `launching` attempt remains occupied
even after claim lease expiry; `trk reap` skips pending attempts. Started claims
retain normal lease expiry. Diagnostics are guidance, not a machine-readable status.

Each ordered result has `issue` and `status`: `preview` contains only selection
identity, `started` adds normal launch `data`, and `failed` or `skipped` adds `error`.
`skipped` means capacity or readiness changed after selection; it does not fail
the tick or select a replacement. A `failed` outcome makes the command exit nonzero
using the first failure's code. The error envelope includes the complete result
under `error.tick`, plus `error.worker`, `error.results`, and `error.attempts`.
Successful launches are not undone. Dry-run, full capacity, and no matches use
the ordinary success envelope.

### Adoption

`adopt ID --target REF` and `adopt ID --branch NAME --base BASE` return `issue`,
`dry_run`, `current_binding`, `current_workspace`, `action` (`prepare`, `fetch`,
`reuse` or `unchanged`), `binding`, `observed_head`, `warnings`,
`fresh_verification_required`, `applied`, `reprepare` and `recovery`. A new
preview has no publication actor or timestamp. `applied` means a new revision
was published, not that work was launched. `reprepare` requests a fresh path
after removal of a previously published checkout; `recovery` identifies an
interrupted preparation. If the outgoing workspace cannot be inspected,
`current_workspace.error` describes the problem and `exists`, `branch`, `head`
and `clean` are null. Destination errors still refuse adoption.
Refusals use the error envelope with a hint and applicable identity, owner,
registered path or partial preparation details.

`adopt ID --abandon-preparation BRANCH` returns `action: "abandon_preparation"`,
`issue`, `dry_run`, `applied`, `current_binding` and `preparation` (`repository_id`,
`branch`, `worktree`, `actor`, `at`). Here `applied` means the pending reservation
was released. No checkout or published binding changes. The issue event records
the released preparation in `payload.changes.adoption_preparation.from`.

`show` includes `work_binding` when adopted. It identifies the revision and
previous revision, actor and time, local repository and Git identity, workflow,
landing and policy, nullable `resolver_digest` and `provider` identity, source and
destination repositories, branch and base, observed head, worktree and physical
identity, plus nullable `target` (`id`, `reference`, `label`, `state`, `inputs`).
For example, the standard GitHub resolver supplies a PR URL as `reference` and
its number as `inputs.pr`. Run receipts and full plans expose the run’s own `work_binding`.
An accepted gate retains its originating plan under `obligations.selected_plan`.

### Run receipts and full plans

`trk run` returns a compact receipt by default, including read-only `--dry-run`
previews and claim-creating `--print` preparation. It contains `issue` (an ID
string), its nullable `repository`, `run_id` (null in previews), `actor`, `agent` and `harness` names,
`routing` (`type`, `workflow`, `landing`, `compute`), `model`, `reasoning`,
the `workspace` summary and `base`, `worktree`, `session_dir`, `terminal`, `launcher`,
`status`, `warnings` and `briefing_delivery`. Status is `preview`, `prepared`,
`started` or `exited`; `exited` adds a nullable `exit_code`. Started results retain `briefing_sent`, placement
details and a `diagnostics.command` pointing to `trk log ID --json`.
`briefing_delivery` is `not_started` for preview/preparation; started results use
`harness_invocation` for argument/file delivery, `launcher_delivered` for a
successful terminal send, or `not_delivered`. These report launch/delivery only,
not harness acknowledgement or completion. Prompt text, provenance, `execution`
and `plan` are omitted. Compact previews also include `manifests`; full plans
include `issue.repository`, `identity.home` and `provenance.manifests`.
In version 12 a plan for a stored issue retains the full issue repository object;
use `issue.repository.primary_root` instead of `issue.repository.root`.
An agent preview without an issue can use a synthetic checkout object with
`primary_root` and a null `id`. Retained historical plan snapshots are unchanged.

`--full` preserves the previous full output shape: the redacted plan is the
top-level `data` for previews and `--print`, and the `plan` field for started
and exited results. It does not change preparation, launch or persisted snapshots.
With `--limit N` above one, `data.results` contains ordered
`{issue, status, data}` successes or `{issue, status: "failed", error}` failures;
each success uses the same compact/full choice. A failed batch returns all
outcomes in `error.results` and exits nonzero; successful launches are not undone.

For retained plans, use `trk log ID --json` and inspect `payload.launch_plan`, or
`trk show ID --verbose --json` and inspect `launches[].plan`. Run history through
`trk runs ID --json` or `trk show ID --with runs,claims --json` retains attempt
identity and lifecycle evidence; it is not a recompilation of historical plans.
`runs` also reports `workspace` (including `cwd` and any `configuration` target)
and `session_dir` when a launch plan was recorded. These paths describe the
original attempt, not the checkout or directory used to inspect it.

Started launches also persist a separate `set` event with
`payload.launch_delivery` containing `run_id`, redacted `launcher_output`,
`warnings` and `briefing_sent`, so compact
output does not discard launcher diagnostics.

### Durable run diagnostics

`runs ID` returns all retained managed attempts for that issue, not only live
sessions. Each row includes the durable run fields directly (`id` is the run
ID, `issue_id` is the exact issue ID, plus actor, harness, worktree, branch,
launcher/terminal bindings, authority generation and outcome). When recorded,
`repository_id` and `checkout` identify the **original** association. `checkout`
contains `primary_root`, `git_common_dir` and `git_identity`. Both keys are
omitted for runs without a recorded checkout, unlike the nullable `repository`
in a compact receipt. These records survive restart and launcher outages.
`show ID --with runs` remains the stored, runtime-independent history.

The added read-time fields are independent:

| Field | Meaning |
| --- | --- |
| `terminal_presence` | Boolean or null when unknown; probes only the recorded launcher/terminal. A failed connection does not mean the terminal is absent. |
| `harness_ready` | Boolean or null when unknown; terminal visibility alone is insufficient. |
| `harness_activity` | Optional Rex-reported OSC 7501 root state (`idle`, `working`, `blocked`, `done`, or `error`) matching the current run's harness. Activity only; never readiness or authority. The dashboard harness field shows `name(state)` when available and retains its readiness fallback otherwise. Historical and non-Rex runs retain their diagnostics. |
| `claim_authority` | `claimed`, `expired`, or `none`, for this run's current matching claim and authority generation. An older attempt never inherits its replacement's authority. |
| `waiting` | Waiting context for this run, or null; independent of terminal presence. |
| `cause` | Optional immediate restoration cause of this run's matching session claim; never inherited from another run or an earlier ancestor. |
| `result` | Optional immutable result referenced by that exact cause, including its accepted snapshot, runner observation time and bounded evidence; absent for human continuation and ordinary claims. |
| `delivery` | Object with persisted `inbox` receipts and nullable latest matching `wake` disposition. Receipt state does not imply claim authority. |
| `recovery` | Nullable operator guidance, not an automatic state transition. |

Reads do not mutate issue, claim, run or inbox state. Rex OSC status is
presentation-only, never authority, harness verification, issue completion or a
delivery acknowledgement. See [durable runs](sessions.md#durable-runs).


## JSONL

`--format jsonl` writes compact, unwrapped JSON values rather than the versioned
success envelope:

- `list` and `ready`: one issue (or `--fields` projection) per line. No matches
  produce no stdout.
- `log`: one timeline event per line. Each event has `seq`, `issue_id`, `actor`,
  `at`, `op` and `payload`; notes are events with `op: "note"` and their text in
  `payload.body`.
- Other results: one line containing the command's whole `data` value. In
  particular, `show 04kq7 8md2x --format jsonl` emits **one array**, not one issue per line.

JSONL success values have no `ok` or `schema_version` wrapper. On failure the
renderer instead writes the same **pretty-printed, potentially multiline error
envelope** as JSON mode. Check the process exit status before treating stdout as
a stream of successful rows.

```sh
trk list 'state!=closed' --fields id,state,type --format jsonl
trk log 04kq7 --format jsonl
trk show 04kq7 --json | jq '.data.derived'
```

## Local API

`trk server start` and the local web `trk dashboard` start or reuse one
background process for the selected `TRK_HOME`. `trk server run` instead
owns it in the foreground until Ctrl-C or `trk server stop`; a second
foreground owner is refused. Start and status print the loopback origin
and private socket path in JSON, never credentials. There is no login or
boot service. The next local server start resumes enabled automation.

`trk server status --json` reports `running` separately from
`automation.queue.enabled`, observed `automation.queue.status` and
`automation.workers_enabled` (persisted intent, not a liveness count).
`trk server logs --json` shows lifecycle events from the last 32 KiB of
`server/server.log`, not request bodies, headers or process stderr. Neither
starts a service. Starting the local server resumes enabled workers and queue
checks, including automatic merges. Even ordinary reads such as `list` and
`show` can start it. `trk server stop` refuses new ordinary requests and
automation, closes live streams, and waits for admitted checks, launches and
requests before reporting success. While waiting, `status` still reports
`running: true` and adds `shutdown` with request and store job counts, an
admitted worker name, and whether force was requested. When available,
`gate_count` is the total number of active gates, while `gates` lists a bounded
set of their IDs and stages. `trk server stop --force` interrupts only server-owned
checks and does not cancel admitted store work. Private `server status` remains available
after editing the configured user; tracking and pairing still require the matching
user or a restart. Progress goes to stderr in pretty mode or
when stderr is a terminal, including when stdout is captured as JSON. JSON
stdout contains only the final receipt with `{"running":false}` on success.
If stop observes a replacement instance, it returns `busy` without stopping it.
Gate progress comes from the draining owner; the stop client does not open
the database to display it. Stop does not change intent, stop launched sessions,
upgrade storage or install anything. Check the outcome of a disconnected write
before retrying.

Before pairing, the CLI checks the private server's binary version, protocol,
console generation, installation and database identities and versions, and
configured user. Use the original binary's `trk server stop` (Ctrl-C for
older foreground owners), then `trk dashboard` with the intended binary.
If the owner is uncertain, don't kill a PID or delete files. Check
`trk server status` and `trk server logs`. For incompatible storage see
[offline recovery](install-upgrade.md#recovery--rollback).

The home must be yours and not writable by other users. The server uses
`server/api.sock` (0600) under a private directory (0700). It can recover
a refused stale socket, but won't replace a live or inaccessible endpoint.

From another terminal, in the same installation:

```sh
cd "${TRK_HOME:-$HOME/.trk}"
curl --unix-socket server/api.sock http://localhost/api/v1/dashboard
curl --unix-socket server/api.sock -X POST http://localhost/api/v1/bootstrap
```

The second response is private. Open its exact `origin` and paste the
one-use `code` within 60 seconds to open the live web console. Don't log
the response or put secrets in links. Socket access trusts the same OS
user, not an actor name. Post `{"code":"…"}` as JSON to `/api/v1/session`
on that socket or from the exact browser origin. Send the returned `token` as
`Authorization: Bearer …` on the same home socket or paired origin, including
streaming `fetch` requests. API clients should keep it in memory. The dashboard
keeps only the bearer, not the pairing code, in origin- and tab-scoped session
storage for reloads. Don't put either secret in a command line, URL, prompt,
preview, environment file or log. No cookies, redirects or CORS. Treat issue
text, links, logs and events as untrusted data.

**Trust boundary:** anyone with this OS account's socket access can pair as
the owner. This protects against unrelated web sites and other OS accounts,
not malicious programs running as you. In particular an agent with arbitrary
local execution could open the socket, edit files or run the CLI.
Use separate OS accounts and storage for mutually untrusted clients.

### CLI tracking client

Online commands use the local API without a new flag or pairing step. With
queue or worker automation enabled, `list`, `ready`, `show`, `whoami` and
dashboard snapshots can start the local server **even for agent readers**.
The server schedules under the saved operators, not the reader. Other cold
requests use a private service that exits after one request unless explicitly
starting a service. A running home uses its negotiated private socket.
An incompatible or unresponsive owner is an error, not permission to open the
database directly. [Try it in isolation](install-upgrade.md#try-the-tracking-cli).

Native release archives include `api/openapi.json` (OpenAPI 3.1, document
1.12.0), `api/client.mjs`, its TypeScript declarations and generated route
table. Keep these files together. The server publishes the same contract at
`/api/v1/openapi.json`. In Node, use `createClient({socketPath})` with the
private `server/api.sock` and call `serverIdentity()` first (protocol 4).
The browser's `createClient()` omits private operations. Neither client
silently retries a mutation.

Only the local socket accepts `POST /api/v1/tracking/session`, `/api/v1/tracking/read`
and `/api/v1/tracking/write`. Use `Host: localhost`, no Origin and `If-Match`
with the quoted instance from `/api/v1/server`. The OS account is trusted for
CLI attribution (including `--as`), not the daemon's environment. A private
session grants one call; paired web tokens cannot establish or use these
sessions. Use the returned generation even on a retry. A wake rotates managed
authority; new commands follow the restored run unless explicitly pinned.
See the served OpenAPI document for request variants and domain errors.

#### Operation and authorization matrix

Each row below is a private CLI operation, **not** a grant to paired readers,
web operators or delegated runs. Read means installation access. Write means
a named actor subject to issue, claim, run, generation and repository checks;
human means the operation additionally requires human attribution. Browser
and delegated rights remain limited to their own endpoints.

| Commands | Tracking operations | Required authority |
|---|---|---|
| `whoami`, `fields`, `tag list`, completion, `list`, `ready`, `show`, `observe`, `log`, `runs`, `graph` | `queries` (one sample per observation) | Read; actor for actor-relative queries |
| `repo list`, `repo move` | `repositories`, `move_repository` | Read / write; prove checkout identity for move |
| `agent list`, `agent preview`, `agent check`, `gates` | `catalog`, `lifecycle.gates`, `gate_origin` | Read; inspect configuration, not permission to run a gate |
| `create`, `edit`, `dep add/remove`, `link`, `unlink`, `note` | `issues` editor inputs and changes, `note` | Read inputs / write changes; `create --run` then launches the returned ID |
| `epic list/create/edit/rename/archive` | `issues.epics`, `issues.epic_*` | Read list / write changes |
| `claim`, `release`, `renew`, `wait`, `close`, `reopen` | `lifecycle` changes | Write; ownership, gate policy and takeover rules apply |
| `resume`, `resume --chat-reply` | `resume`, `chat_reply` | Human / original waiting agent reporting a direct human reply in that chat, for either wait kind unless opted out |
| `sessions`, `run --dry-run`, `run`, `attach`, `send`, `reap` | `runtime.sessions`, `preview`, `launch`, `attach`, `send`, `reap` | Read sessions; attributed preview; write for dispatch (including `--print`); pinned launcher and session checks |
| `gc --dry-run`, `gc` | `runtime.cleanup_plan`, `cleanup` | Inspect / write; resource ownership and caller terminal protections apply |
| `queue [list]`, `queue schedule/locks/status/run` | `runtime.queue_list`, `queue_schedule`, `queue_locks`, `queue_status`, `check` | Read status and plans; write one pass; human for `--watch` |
| `queue start/stop/unlock`, `dashboard --revive-queue` | `runtime.start_queue`, `stop_queue`, `unlock_queue`, `revive_queue` | Human; unlock also checks holder liveness |
| `worker list/status/destination`, `worker tick`, `worker forget` | `runtime.workers`, `worker_status`, `destination`, `selection` (dry run), `tick`, `forget` | Read views; write tick or forget an eligible retired worker |
| `worker start/stop`, `worker destination --rebind` | `runtime.start_workers`, `stop_workers`, `rebind` | Human; rebind requires a live destination |
| `dashboard` (`dash`), `import lookup`, `server status` | `runtime.dashboard`, `repository_id`, `import_lookup`, `automation`, server identity | Read; pairing grants separate browser rights |

Runtime requests include an absolute caller `cwd`. Only explicit placement
coordinates (Rex block and client, HC terminal, Herdr space) and color policy
travel with it. Launcher endpoints and executable discovery come from the
host's configuration and process environment, not a client-supplied PATH,
Git context, environment map or command string. Select the checkout explicitly;
cwd does not retarget stored work.

Use a new UUIDv4 `Idempotency-Key` per write. After disconnect, retry only
with identical input and attribution, including context and generation, and
a fresh one-use grant on the same owner. Check `Ok` or `Err` even on HTTP 200.
A conflicting key fails. An uncertain external action, a private launch plan
or a spent executor ticket cannot be dispatched again. Inspect history and
automation status before acting. Dry-run checks without watch leave no receipt.

#### Local boundaries

- Arguments, files, stdin, editors, completion display, polling deadlines,
  Graphviz, rendering, browser opening and `queue log` / `server logs` file
  tails stay local. No raw shell or argv endpoint is available.
- `server start/run` and foreground Tailscale bootstrap own listeners.
  `server stop` uses instance-checked private control. Neither browser grants
  nor tracking requests can replace the server executable.
- Attach, interactive foreground launch and queue execution need the original
  descriptors, signals or restart identity. The service issues a single-use
  reservation bound to caller and action; only the internal executor consumes
  it. Session supervision, worker admission and one-request service processes
  are internal host roles, not alternate user commands.
- `install`, `backup`, `upgrade` and `import plan/apply/verify/activate/rollback/keep`
  are local maintenance so [recovery](install-upgrade.md#recovery--rollback)
  works without a compatible server. Activation, rollback and keep require a
  human. Preserve the full stopped home as well as a consistent SQLite backup.

### Tailnet dashboard

[`trk dashboard --tailscale`](install-upgrade.md#private-https-with-tailscale)
has a separate foreground owner, loopback backend and private pairing socket
(`tailscale/api.sock`, compatibility and bootstrap only). It serves the **same authenticated
browser API** as loopback, not the local socket. **Pairing can authorize
code execution on the host.** Filters don't limit authority. Only the exact
printed HTTPS authority is accepted; forwarded headers do not set the host,
origin or principal. Exchange the separate code at that origin with
`POST /api/v1/session`. No browser bootstrap. Neither codes nor bearers
cross between local and tailnet servers; revoke a managed grant on the
server that issued it. Restart incompatible owners before pairing again.

### Sessions and writes

`GET /api/v1/session` identifies the bearer. Both dashboards pair as the
human in the home's `[user] email` at startup, or as a `reader` if unset.
Human operations, confirmations and destination requirements are the same
on both origins. A configuration change never upgrades a live session.
`--as`, `TRK_ACTOR` and run environment do not identify callers. Paired
sessions expire after 24 hours without activity. The console reports deliberate
interaction with an empty `POST /api/v1/session/activity` at the paired origin;
terminal key presses and paste also renew the session. Reads, background refresh,
stream connections, keep-alives and retries do not renew it. At expiry the bearer
is rejected and live event and terminal connections end. `DELETE /api/v1/session`
revokes it immediately, and a restart requires pairing again. Socket reads still
work without a bearer; writes never do.

`POST /api/v1/operations` takes one JSON operation (64 KiB maximum).
Send `Content-Type: application/json`, a bearer and `Idempotency-Key` with
a fresh lowercase hyphenated UUIDv4 per intent. All browser writes require
the exact paired `Origin`; socket calls use `Host: localhost` and no Origin.
Don't put parameters in the URL. For example:

```json
{"note":{"issue":"04kq7","body":"Reproduced in a clean checkout"}}
```

For issue writes, a human can also POST JSON to these two endpoints
with the same bearer and origin rules but **without** an idempotency key:

- `/api/v1/catalog`: send `{}` for independent work, or
  `{"checkout":"/absolute/path"}` to explicitly select a trusted checkout.
  Selection trusts its primary `.trk/config.toml`, including executable
  instructions for future automation. Check the returned primary `checkout`,
  `default_type`, `types` (ordered fields and repository policies), `tags`
  and active `epics`. Use the opaque `catalog` value for this destination.
- `/api/v1/preview`: send an issue operation as below. It validates and
  rolls back, returning projected `title`, `state` and `ready`. It reserves
  nothing. Send the same body to `/api/v1/operations` with a fresh key
  to commit. The result is `{"id":"…"}`. For example:

```json
{"create":{"catalog":"…","title":"Compare crossings","answers":{"question":"Which ferry?","scope":"Weekdays"}}}
```

`create` defaults to no repository even with a filter. On `edit`, omitting
`checkout` keeps the association and `""` detaches. Omit unchanged fields;
`answers` replaces all answers and converts legacy text. Empty `epic` or
`difficulty` clears it; `tags` replaces membership. `blocked_by` and `blocks`
accept arrays of exact IDs on create. To add a blocker to an existing issue:

```json
{"dependency":{"issue":"04kq7","revision":"…","blocker":"8md2x","remove":false}}
```

Use `revision` from the target's latest issue detail for `edit`, `dependency`,
`link`, `unlink`, `claim`, `release`, `close` and `reopen`. See the OpenAPI
`IssueChange` schema for each body. On 409 `stale_issue` or `stale_catalog`,
refetch, reconcile your draft and preview the revised intent before committing
with a **new** key. Never substitute a fresh revision blindly.

Paired humans can `create_epic`, `edit_epic` and `archive_epic`. Use the
entry's `name` and `revision` from `/api/v1/navigation` to edit or archive.
An edit also requires `new_name` and `description`: send the current name
to keep it or an empty description to clear it. Both fields commit together,
and the response returns the resulting `name`. On 409 `stale_epic`, refetch
and review the current entry before sending a new request with a new key.

Humans can also `delegate` with an exact `run_id` and `generation`.
Delegation returns an independent bearer with a fixed one-hour
limit, **not** a launcher, wake or human approval. Deliver it privately.
The server checks the active run, role, issue, repository, claim, lease and
generation. All managed roles may read and add notes across the graph; `renew` and `wait` are confined
to their assignment. Waiting, expiry or replacement invalidates that access.
Delegate again after a verified wake; old tokens never follow a generation.
The human can revoke a grant with `DELETE /api/v1/agent-sessions/{id}`
using the delegation **request ID**, never the token.

After disconnect or 503 retry the **same** operation and ID, even after a
restart. A committed database change returns its original result for the
same principal. A different payload or principal gets 409
`request_id_conflict`. Secret delivery is one-shot: 409 `outcome_unknown`
means do not repeat it. Revoke that grant before deciding whether to issue
another. The server never stores the token for replay. Other errors return
`error.code`: 400/422 invalid input, 401 missing or expired session, 403
forbidden or stale authority, 404 unknown target, 409 state conflict.

The CLI retries a disconnected tracking request once with the original
operation ID. **A new CLI invocation has a new ID.** Never repeat an
uncertain write through a new invocation; inspect `show` and `log` first.
The first successful operation adds a receipt table to the installation
database. Preserve it with the database.

### Session controls

Reader sessions cannot use these routes. As a paired human, POST `{"issue":"04kq7"}` to `/api/v1/run-preview`
without an idempotency key. Choose one returned profile, then preview again:

```json
{"issue":"04kq7","destination":{"profile":"tmux"}}
```

For Rex submit the profile only. The response includes `rex_session` with
`name` (the stored primary checkout's folder name, or `trk-independent`) and
`decision` (`create` or `reuse`). Preview creates nothing. Conflicting project
folder names or duplicate exact Rex session labels are refused; the API does
not accept session IDs or labels. Check repository, trusted manifests, workspace
and landing. Launch trusts executable settings, including ignored primary
checkout configuration. POST to `/api/v1/session-actions` with a fresh
`Idempotency-Key` as above and the exact reviewed destination and approval:

```json
{"launch":{"issue":"04kq7","destination":{"profile":"tmux"},"approval":"…"}}
```

To append a one-time message to the initial prompt, include the same optional
`note` string in the destination preview and the `launch` object. The text is
literal, can contain newlines, and is not an issue note. Omitted or whitespace-only
text leaves the prompt unchanged.

Review again after a changed message, issue, configuration, Rex server identity, or
matching session, or after a dashboard server restart. No fallback to another
profile or the dashboard's terminal. Running
sessions have independent supervisors. After restarting, pair again and use
the original issue and run IDs. Retry lost responses with the **same key and
body**. A successful receipt is replayable; `outcome_unknown` means inspect
the recorded run and launcher, never submit a second launch or message.

Other `session-actions` take one of these keys:

- `send`: `issue`, `run_id` and `generation` from the current attempt,
  plus a nonblank `message`.
  `delivered: true` confirms launcher delivery, not acknowledgement or completion.
- `resume`: same target, `wait_id` and a nonblank `message`. Human authorization
  only, not a chat reply. Targets only the original live session; admission
  can be queued without restoring a claim. Set
  `allow_pass_wake: true` only to authorize one further successful pass-wake.
- `wait`: `issue`, `revision` and `reason`. A named wait adds `gate`,
  typed JSON `params` and optionally `on_pass` and `every` as permitted by
  discovery. No force, server file paths or handler selection. A claimant can
  wait; only a human can replace a wait. Replacement creates a new identity;
  previous observations remain evidence for their original wait.

### Terminal stream (`trk.terminal.v1`)

Paired human browsers only, on the local HTTP or authorized private HTTPS
dashboard. Requires a registered local Rex shell (tested with Rex 1.0.1,
API 31, `rex.data.terminal.v1`, bundled libghostty-vt 1.1.0). No Rex.app
selection or Remote Control. This grants **shell-equivalent access** to the
existing process, including retained history.
Treat all output as untrusted terminal bytes, never HTML or browser actions.

1. POST `/api/v1/terminal/availability` with the usual bearer and just
   `{"issue":"04kq7","run_id":"…","generation":1}` from the current attempt.
   `{"available":true}` is advisory. No ticket, reservation or attachment.
2. Open `/api/v1/terminal` on the same host (`ws` for HTTP, `wss` for HTTPS),
   offering only `trk.terminal.v1`. No query, URL credentials or Authorization
   header. Within 3 seconds send one text JSON object (≤1024 bytes) with the
   same three fields **and** `token` (the current pairing session token).
   The upgrade alone grants no access. Never log frames or save the token.
3. Wait for the first binary message: a complete GHOSTSNP v1 (≤16 MiB).
   Initialize a fresh compatible decoder. Later binary messages are raw VT;
   feed them in order, including across split UTF-8 and escape sequences.
   Apply interleaved text JSON in that same order:
   - `{"size":[cols,rows,cell_width_px,cell_height_px],"mine":true}` reports
     actual dimensions (zero pixel values mean unknown) and geometry ownership.
   - `{"theme":{…}}` replaces defaults: nullable `foreground`, `background`,
     `cursor` (RRGGBB, optional `#`), `palette` (array of `index=color`) and
     `scheme` (`light` or `dark`).
   - `{"exit":0}` reports child exit, followed by close. Keep the final
     screen read-only; do not treat this as a request to reconnect.

Send text JSON only, ≤32 KiB encoded per frame and message. No extra fields.

- `{"key":{"key":"key_a","text":"a","unshifted_codepoint":97}}` accepts
  optional boolean `shift`, `ctrl`, `alt` and `action` (`press` by default,
  `repeat` or `release`). Use `key_a`…`key_z`, `digit_0`…`digit_9`, `space`,
  `backquote`, `backslash`, `bracket_left`, `bracket_right`, `comma`, `equal`,
  `minus`, `period`, `quote`, `semicolon`, `slash` or `unidentified` (e.g.
  committed IME text). Up to 64 UTF-8 bytes of non-control text; unshifted
  Unicode scalar or zero. For Ctrl+C use `key_c`, `ctrl:true`, empty text, 99.
  For `arrow_up/down/left/right`, `backspace`, `enter`, `escape`, `tab`,
  `delete`, `end`, `home`, `insert`, `page_down`, `page_up`, `f1`…`f25`,
  use empty text and zero. Keys go directly to the pane, not Lua shortcuts.
- `{"paste":"…"}` sends one nonempty paste (≤16 KiB UTF-8, no NUL).
- `{"resize":{"cols":100,"rows":32}}` explicitly takes **only this block's**
  geometry and requests 2–500 columns × 2–250 rows. Send on deliberate
  activation, not background refresh. Trust `size`, not the requested value.
  `"release"` gives up geometry. Ownership never gates typing.
- `"detach"` or close disconnects without closing the block or changing the
  claim or wait. Running and waiting attempts are eligible. A session transfer
  ends an open stream; a fresh attach resolves the same block in its new session.

Eight concurrent upgrades/streams/probes per server, no replay queue. Allow
3 seconds for Rex attachment, 10 for snapshot, 3 per live operation or output
batch. Authority and placement are checked on traffic and every second idle.
Close codes: 1000 detached/exit, 4400 invalid frame, 4401 expired/revoked or
invalid token, 4403 forbidden, 4406 incompatible stream, 4408 timeout, 4409
unavailable/stale. Upgrade failures, oversized frames and transport failures
may disconnect without a code. **Never retry input or reconnect automatically**;
delivery may be uncertain. On explicit reopen discard all decoder state.

### Automation controls

Expand **Queue** on either paired dashboard. A human session is required
for these endpoints, even over the private socket. Opening the panel, reading
the log and previewing selections never start a supervisor or reserve work.

- `GET /api/v1/automation` returns queue intent, runner and supervisor
  liveness, saved pause and cleanup policy, the gate schedule, the latest
  20 gate attempts (including unfinished reservations, observations, receipts,
  disposition and delivery), and workers across known checkouts. Owners free
  capacity while waiting. The selection preview uses the current query, view
  order and capacity left after eligible resumptions; it is not a launch promise.
  Worker `rex_routing` is `repository` by default, `fixed` for an explicit
  fixed-session worker, or null without a definition. `destination` does not
  expose a dormant fixed binding in repository mode.
- `GET /api/v1/automation/log` returns `text`, the last 32 KiB of shared
  supervisor output. No path or command input is accepted.
- `POST /api/v1/automation/actions` requires `Idempotency-Key` and a reviewed
  body such as `{"confirmed":true,"revision":"…","control":{"start_queue":{}}}`.
  Use the top-level revision for `start_queue` or `stop_queue`, or the
  worker's own revision and exact `worker` key for `start_worker`,
  `pause_worker` or `bind_worker`. Binding requires `rex_routing = "fixed"`,
  the selected Rex `profile` and a full `session_id` on its configured
  server. Pause first. Binding never starts admissions and a browser start
  never borrows a caller pane.

Queue start uses the saved watcher options. Stop leaves workers enabled;
pausing a worker never stops its sessions or the queue. `enabled` confirms
intent, not runner readiness. Dashboard stop persists intent without waiting:
`draining` means active checks are finishing, and `interrupting` means a
`"stop_queue":{"force":true}` request is interrupting local checks. Inspect
current status for completion; a receipt is not updated on replay. A `remote`
or `incomplete` result does not confirm shutdown. Refresh and review stale operations. After a lost
response retry only the same request and key; on `outcome_unknown` inspect
the latest state and log before taking further action.

### Reads

Authenticated GETs return JSON directly, without the CLI envelope:

| Path | Response |
| --- | --- |
| `/api/v1/openapi.json` | OpenAPI 3.1 contract |
| `/api/v1/dashboard` | `dashboard --json` snapshot without worker log paths; optional `?repo=` takes a recorded repository **ID**, not a path. Send the returned weak `ETag` in `If-None-Match` for a 304 on unchanged content. |
| `/api/v1/navigation` | Issue index including closed issues, issue types, assigned tag names, dependency edges, epics and configured view names |
| `/api/v1/navigation/views/{name}` | Ordered issue IDs for a configured view |
| `/api/v1/issues/{id}` | Exact string ID; issue including opaque `revision`, dependencies, notes, events, claims and runs |
| `/api/v1/sessions` | Active and waiting session diagnostics |
| `/api/v1/issues/{id}/runs` | Durable attempts, `can_wait` and current `run_id`, `generation` and optional `wait_id` |
| `/api/v1/issues/{id}/gates` | Eligible gate definitions, disabled reasons and typed parameter constraints |
| `/api/v1/activity` | Latest dashboard activity, newest first. With `?issue=ID`, the issue's full timeline, oldest first. |

`GET /api/v1/events` is a server-sent event stream. Subscribe before
reading. Every connection sends `resync`, then `invalidate` on global
dashboard content changes, including liveness without a write. The event
ID and data are the **global** dashboard token. Refetch active reads on
either event; use the filtered snapshot's own ETag for conditional reads.
Changes can coalesce. Reconnect after disconnect; there is no event replay,
even with `Last-Event-ID`. Pair again if the session expired.

## Dashboard long polling

`trk dashboard --json` is global. `--repo PATH` restricts issue rows, counts,
issue activity and check history to that checkout. `repository_filter` is the
selected primary root or null. `repositories` is the full recorded inventory,
even for checkouts with no open work. Queue state, workers and epic totals stay
global, including queue-setting events in `activity`. Repeat the selector
when polling. The selector, inventory and displayed dependency edges all
affect the token, including changes outside the visible rows. An unused
checkout matches no issues and is not added to the inventory by a read.

Every `trk dashboard --json` snapshot includes `data.etag`, an opaque, stable
hash of the snapshot. Compare it as a string; do not parse it. Only these paths
are excluded from the hash:

- `data.etag` itself
- `data.generated_at`
- `data.queue_runner.heartbeat_at`
- `data.queue.runner.heartbeat_at` (the same runner, also exposed under `queue`)
- `data.queue.supervisor.heartbeat_at`
- `data.queue.scheduler.operations[].elapsed_ms` (derive live elapsed time from `started_at`)
- `data.workers[].supervisor.heartbeat_at`

All other snapshot fields participate, including runner and supervisor presence
and liveness. Heartbeat-only updates do not change the token, but a stale runner
or supervisor disappearing from the snapshot does, even without a database write.

Use `trk dashboard --json --wait-change <ETAG> [--timeout <DURATION>]` to wait
for a different snapshot. An empty token (`--wait-change ""`) or a stale token
returns immediately. A matching token waits until the snapshot changes or the
timeout expires. The timeout defaults to `240s`, is capped at `300s` (larger
durations are clamped), and accepts the usual duration units such as seconds
and minutes. `--timeout 0s` returns immediately.

Long polling requires the literal `--json` flag: automatic JSON output,
`TRK_FORMAT=json`, and `--format json` alone do not qualify. Omitting it with
`--wait-change`, or using `--timeout` without `--wait-change`, returns `bad_args`.
Both a change and a timeout return the latest complete snapshot in the ordinary
`{"ok":true,"schema_version":14,"data":...}` success envelope and exit 0.
On timeout the token may be unchanged; no separate timeout result is emitted.

The service polls SQLite `PRAGMA data_version` and recomputes the snapshot
for time-based liveness changes. The read takes no write transaction. Like
other [online reads](#cli-tracking-client), it can start enabled automation.

For example, a shell client can fetch an initial snapshot and then long-poll,
ignoring unchanged timeout responses:

```sh
etag=''
while :; do
  snapshot=$(trk dashboard --json --wait-change "$etag") || exit $?
  next=$(printf '%s\n' "$snapshot" | jq -er '.data.etag') || exit $?
  if [ "$next" != "$etag" ]; then
    printf '%s\n' "$snapshot" # Replace with your snapshot consumer.
  fi
  etag=$next
done
```

## Issue objects

The normal issue representation contains:

| Fields | Meaning |
| --- | --- |
| `id`, `title`, `description`, `priority`, `type` | Authored identity and content; priorities are `P0`–`P3`, and type is required. |
| `repository` | Stored checkout object or null. Its opaque `id` is a repository ID, not the issue ID. |
| `content` | Tagged original content: `{"kind":"legacy_description","text":"..."}` for legacy issues, or `{"kind":"fields","fields":["name", "..."],"answers":{"name":"original text"}}` for named answers. `fields` is the filing-time order; `show --verbose` also includes `origin`, the catalog's field-list provenance. Empty lists and historical names survive later type changes/removal. `description` remains unchanged for legacy issues and is empty for fields content. |
| `epic` | Optional curated epic name or null. Unknown or archived assignments return `invalid_field` with active epic names in `error.allowed`; assignment never creates one. |
| `tags` | Sorted, duplicate-free tag-name array; old and untagged issues return `[]`. Removed definitions remain visible on existing members. |
| `difficulty` | Optional authored estimate: `"small"`, `"standard"`, `"hard"` or null. Never inferred or backfilled; independent of priority and ready ordering. Create events include the input; edits and clears record attributed `set` events with `changes.difficulty.from` and `.to` (null for absence). |
| `blocker_mode` | Incoming blocker policy: `"all"` (default) requires every blocker to finish as done; `"any"` requires one. No blockers satisfies either mode. |
| `state`, `close_reason` | State is `open`, `claimed`, `waiting` or `closed`; close reason is `done`, `abandoned` or null. |
| `waiting` | Null unless waiting. Otherwise a durable accepted snapshot with `kind` (`"manual"` or `"gated"`), `wait_id`, lifecycle `revision`, `accepted_at`, `pending_work`, nullable `repository`, `original_claim` and bound `obligations`. See [accepted waits](#accepted-waits). |
| `claim` | Active claim or null. Contains `actor`, `on_behalf_of`, `claimed_at`, `lease_until`, `worktree`, `host`, `agent`, `terminal`, and optional pinned `launcher` and immediate restoration `cause`. A waiting session's ended claim is not an active claim. |
| `deps` | When requested, `blocked_by` and `blocks` arrays of `{id, repository, title, state, close_reason, priority, epic}`; `repository` and `epic` are the other issue's checkout object and epic name (each nullable). `close_reason` is `done`, `abandoned` or null. List/ready and ordinary show include blocker relationships. |
| `derived` | Computed read-time state: `ready`, `blocked_by` (unsatisfied blocker IDs when the mode is not satisfied, otherwise empty), `due`, and `unblocks_higher_priority` (outgoing edges to non-closed higher-priority issues, with `id` and `priority`; not a promise of downstream readiness). When blockers exist, also `progress: {total, closed}`: `total` counts all incoming blockers; the historical key `closed` is a done count, excluding abandoned blockers. |
| `created_by`, `created_at`, `updated_at`, `closed_at` | Authorship and timestamps; `closed_at` is null before closure. |

Additional fields depend on context:

- `links` appears only when nonempty; each entry has `url` and an optional `label`.
- `wake_count` appears when positive and the issue is waiting or claimed.
- `show ID` defaults to `--with deps,notes`. `--with` replaces that selection,
  always retaining dependencies; `--with all` selects notes, events, dependencies
  and both histories. Notes have `seq`, `actor`, `at`, `body`, `amends` and
  optionally `wake`.
  Events use the timeline shape above. Historical claims add `released_at` and
  `release_reason` to the claim shape.
  Selecting `claims`, `runs` or `all` includes both claim history and `runs`, the
  durable execution history. Managed claims add `run_id` and
  `authority_generation`; manual claims omit them. Run records survive claim
  release and terminal loss, and expose optional worker ownership, launch intent,
  workspace and terminal outcome without probing a runtime. Wait/wake retains the
  run ID but rotates the claim and authority generation.
  Inbox receipts do not promise exactly-once effects. Queued work can be revoked
  before consumption; acknowledged but unsettled work is uncertain and is not
  automatically replayed after restore or replacement.
- `show` adds `routing` when the current issue type and catalog are available.
  The concise form contains `type` and `route` with `agent` and `workflow`
  names. `--verbose` includes selection and route provenance. A missing
  checkout or invalid repository catalog does not substitute a user route.
  Use `trk run ID --dry-run --full --json` to inspect a prospective workspace.
- `show` adds `launches` when schema-2 run plans have been recorded. Default
  entries contain `claim`, `at`, `actor`, `status`, `agent`, `model` and `run_id`
  when recorded. `trk show ID --verbose --json` instead retains the previous
  detailed entries: `claim`, `at`, `actor` and the redacted `plan` frozen for that
  prepared/launched session. `plan.difficulty` is null for an absent estimate,
  distinct from explicit `"standard"` even when both select normal compute.
  `plan.provenance.compute_selection` records the mapping/default origin chain;
  `plan.provenance.overrides` records explicit flags. `compute`, `harness`,
  `model`, `reasoning` and `execution.argv` describe actual resolved compute.
  Later issue/config edits affect later runs, not old entries.
  `--with events` is unchanged: the timeline retains the same snapshot in
  `payload.launch_plan`.

Issue timestamps are RFC 3339 UTC with second precision, such as
`2026-11-21T18:02:11Z`; operational timestamps such as heartbeats can include
fractional seconds. Relative times are a pretty-output presentation only.
Derived fields are not stored. See [sessions](sessions.md) for claim metadata and
[waiting and queue](waiting-and-queue.md) for waiting state.

Only `state: "closed"` together with `close_reason: "done"` satisfies a blocker;
abandoned blockers never count. `derived.ready` also requires the issue to be
open. With one done and one abandoned blocker, `any` is satisfied and `all` is
not. Reopening a done blocker recomputes readiness without mutating its siblings.
The `blocker_mode` and dependency-edge `close_reason` fields are additive within
JSON schema **6**.

`dashboard --json` includes `blocker_mode` and `epic` (name or null) on each issue,
and `repository`, `close_reason` and `epic` on every `blocked_by` / `blocks` edge, referring to the other issue.
`blocked_by` includes all direct prerequisites; `blocks` includes only nonclosed
dependents. Both can include issues outside the checkout filter. The snapshot
remains ordered by group, priority, then age; core does not bucket by epic.
`epic_totals` maps epic names with members to their total issue counts across every
state, including closed issues and archived epics. Unassigned issues are excluded.
Every dashboard issue also includes its sorted `tags` array. The snapshot's top-level
`tags` object maps configured tag names to their literal instruction text; historical
memberships can include names absent from this menu. Menu changes affect the snapshot etag.

Browser epic group totals are independent of search and folds.

### Accepted waits

All waiting read paths (`show`, `list`, `sessions`, `runs`, queue listings and
`dashboard`) expose the same accepted identity and immutable payload. Reads do not
reconstruct acceptance from current configuration or query a provider.

- `manual` contains only shared acceptance fields. It has no gate, inputs, handler,
  schedule, interval, deadline, `on_pass`, condition, result or execution fields,
  even as null/default values. It is never due or automatically scheduled.
- `gated` retains the selected gate, definition fingerprint, validated inputs,
  context, pinned display schema, schedule and continuation policy from acceptance.
  Raw shell command fields are not part of accepted waits.
  When a result exists, `result` contains the exact persisted result identity,
  attempt, runner timestamps, accepted snapshot and sanitized observation or
  classified runner error. Older facts are never relabeled as a fresh observation.

`repository` is the checkout snapshot at acceptance or null, not a live probe
or a reference to the directory that starts the queue. `original_claim` records
the original claim/session identity (or null when no historical claim exists);
it is not active authority. Replacing a wait creates a new ID/revision and
preserves the old acceptance record.

Named-gate `waiting.result` and optional issue-level `gate_result` use a
`GateResultRecord`, not the queue pass's `result` string:

| Result fields | Meaning |
| --- | --- |
| `result_id`, `wait_id`, `attempt_id` | Exact durable result, accepted wait and runner attempt identities. |
| `started_at`, `finished_at`, `last_checked_at` | Runner observation times; reading a view does not refresh them. |
| `duration_ms` | Optional runner-measured observation duration in milliseconds, excluding time queued for resumption. |
| `accepted` | The immutable acceptance snapshot, including `gate`, inputs, display schema, obligations and `pending_work`. |
| `evidence.kind: "observation"` | `evidence.observation` contains the validated `outcome` (`pending`, `satisfied`, `needs_attention`), summary and typed facts. Unknown facts remain explicit; they are not inferred successes. |
| `evidence.kind: "runner_error"` | `evidence.error` contains an execution/protocol `kind`, `code` and bounded `diagnostic` (`text`, `original_bytes`, `truncated`); no successful observation is fabricated. |
| `attestations` | Optional independently captured capability evidence, not a handler's self-authorization. |
| `disposition`, `wake` | Optional lifecycle application and wake/delivery details, separate from gate evidence. |

The pinned display schema supplies fact labels and allowed links for all views.
Provider unavailability or later configuration changes do not rewrite historical
facts. A satisfied prerequisite can still reopen with pending work after failed
delivery; a successful delivery does not make `needs_attention` a success.
Inspect exact evidence and current claim authority before following the
[recovery commands](waiting-and-queue.md#reading-evidence-and-recovering-work).

When no wait is active, `show`, `list` and dashboard issue objects may expose
`gate_result`: the latest result of the latest accepted wait, retained after
completion, reopening or delivery failure. A newer manual wait or a new gate
without an observation hides older evidence instead of presenting it as current.
`waiting.result` remains the active wait's result. Neither issue-level field is
a claim restoration cause: `claim.result` and a session/run's `result` still refer
only to the exact result named by that claim's immediate `cause`.

A restored claim's optional `cause` is read from that exact claim's restoration
event, not inferred through ancestry. Human continuation identifies
`human_resume` or `chat_reply` with the exact wait/event; it never invents a gate
result. Gate restoration identifies its exact wait and result. Dashboard sessions
and durable run diagnostics expose the same immediate cause and its exact persisted
`result` when applicable. Neither lookup executes a handler or provider query.

### Waiting schedule and queue runner

`show`, `list`, `ready`, `sessions`, and `dashboard` share the waiting schedule.
For gated waits, `due` means the current next-run time has arrived. It can remain
false while a check is already running. Gates use their accepted schedule and
live `next_run_at`; manual waits have no execution fields and `derived.due` is false.

| Waiting field | Meaning |
| --- | --- |
| `phase` | `"running"` for each wait being checked, otherwise `"queued"` for due gates with a live runner, `"scheduled"` for future gates, or `"stalled"` for due gates without a live runner. Omitted for a manual wait. |
| `queue_position` | Null. A gate can start while earlier entries wait for capacity or a shared resource. |
| `eta_at` | The actual `started_at` for a running gate, otherwise null. No predicted start times. |
| `started_at` | Physical start time of this gate execution in RFC 3339 UTC, or null outside the running phase. |
| `estimated_duration_ms` | Median of this issue's retained condition durations (the integer midpoint for an even sample count), or 30000 when no history exists. Omitted for a manual wait. |

`next_run_at` is an eligibility time, not a reservation. An earlier gate waiting
for a resource need not delay independent gates. A busy runner does not clear
overdue warnings for other waits. A running gate is not itself overdue.

`dashboard.queue_runner` is null without a live watcher or a locally verified
one-shot runner executing a condition. Otherwise it contains `pid`, nullable `host`,
`started_at`, `heartbeat_at`, and `busy` (the queue lock exists), plus nullable
`pause_seconds`, `last_pass_started_at`, `last_pass_finished_at`, `next_pass_at`,
and a `running` array. Each entry contains `issue_id`, `wait_id` and `started_at`,
in admission order. A legacy lock can supply a single entry with null `wait_id`.
Use the gate's accepted `schedule.timeout_ms` for its timeout.

Watcher, lock and execution timing use physical time, independently of the issue
clock. For a one-shot runner the watch/pass fields are null; `heartbeat_at` is
the lock start, not a periodic heartbeat. Among live watchers, the queue lock
holder is preferred, then the oldest watcher, with stable host/PID ties.
Only the live lock holder's gates are reported. Expired watchers, dead/reused
local PIDs and unverified remote one-shot locks never establish a running gate;
reads do not remove their stored rows.

<a id="project-queue-enablement"></a>

### Installation queue enablement

`whoami`, `queue list` (including bare `queue`) and `dashboard` expose the same
installation-wide `queue` object. Schema 6 added it without removing
`queue_running` or `queue_runner`:

```json
{
  "enabled": false,
  "set_by": null,
  "set_at": null,
  "runner": null,
  "supervisor": null,
  "last_failure": null,
  "status": "stopped"
}
```

`enabled` is persisted once per installation, defaulting to false.
`set_by` is the human actor ID and `set_at` the RFC 3339 UTC timestamp of the last
change; both are null until the first change. Repeating the current value
preserves attribution and creates no event. Reads need no actor; core writes
require a human actor, including disabling. An agent acting on behalf of a human
cannot change it.

`runner` has exactly the shape and liveness rules of `dashboard.queue_runner`
above. `whoami.queue_running` remains the raw queue lock record, not a live-runner
probe. `queue list.lock` likewise reports the raw lock independently of `queue`.

`supervisor` is null unless live; otherwise it contains `pid`, `host`, `started_at`
and `heartbeat_at`. Durable nullable `last_failure` records `at`, `message`,
nullable `exit` and `signal`, `consecutive_failures` and nullable `next_retry_at`.
For server-managed checks the runner and supervisor share the local server PID.
See [server queue lifecycle](waiting-and-queue.md#server-queue-lifecycle)
for startup, retry and failure-history semantics.

| `queue.status` | Meaning |
| --- | --- |
| `draining` | Automatic admission is disabled; a targeted watcher or its coordinator is still stopping. |
| `working` | The selected live runner owns the queue lock and is not draining, including manual passes while disabled. |
| `running` | Enabled, with a live runner that does not own the lock. |
| `unmanaged` | Disabled, with a live runner that does not own the lock (for example a manual watcher). |
| `restarting` | Enabled, with a live supervisor but no live runner, during startup or retry. |
| `down` | Enabled, without a live runner or supervisor. |
| `stopped` | Disabled, without a live runner. |

A stale lock alone does not imply `working`. Human-only `queue start` enables
intent and starts or adopts a watch. A start admitted before shutdown can return
`deferred: true` with `enabled: true`, `adopted: false`, `pid: null` and
`supervisor_pid: null`: intent was saved for the next server start, but no watch
was started or adopted. `queue stop` disables intent
and waits for local watchers to finish their active gates, without starting
queued checks or stopping worker scheduling. `queue stop --force` requests
interruption instead. CLI JSON emits one final receipt; check `stopped` and
`outcome` (`stopped`, `remote`, `timeout`, `incomplete`, or `restarted`)
rather than treating disabled intent as confirmation of shutdown. Manual one-shot
`queue run` remains available regardless of enablement. A manual watcher started
while disabled remains unmanaged until it observes enabled intent; after that,
it exits when it observes disabled intent at a safe boundary, including idle polling.

Every actual change appends an installation-wide `set` event with null `issue_id`,
the human `actor`, timestamp `at`, and payload
`{"queue":{"from":false,"to":true}}` (or the reverse). `log` and dashboard
`activity` include these events; pretty timelines describe who enabled or
disabled queue merges.

## Queue schedule

`trk queue locks --json`, `queue status --json` and `queue schedule --json`
share `data.scheduler`. The dashboard and human automation view expose
`queue.scheduler`. `GET /api/v1/scheduler` (generated client `scheduler()`)
returns the scheduler directly with dashboard read access, not log or
control privileges. Private protocol 4 clients refuse mismatched listeners.

- `global`, `non_timer` and each named entry of `pools` give `used` and `limit`.
  Except at concurrency one, a slot is reserved for authenticated timers.
  A removed pool still in use has limit zero. `counts` reports running gates,
  queued, scheduled, stalled, blocked (a subset of due waits), and recovery holders.
- `operations[]` lists each holder in reservation order with `issue_id`,
  `repository_id`, `wait_id`, `kind`, `gate`, `stage`, `started_at`, `elapsed_ms`,
  `timeout_ms`, `pool`, `keys` and `recovery`. A recovery fence retains keys
  without claiming a live slot. Session keys are fingerprinted. A non-gate
  operation may hold locks without consuming gate capacity.
- `checks[]` carries `issue_id`, `repository_id`, `wait_id`, `gate`, `phase`,
  `next_run_at`, `timeout_ms` and the same `admission` as `show ID`'s gated
  `waiting` object. Repository filters restrict issue rows, not installation
  capacity or the IDs needed to find a conflicting holder.
- `admission` gives `keys`, `pool`, `timer`, `stage`, `order` and `blockers`.
  Each blocker identifies its `kind`, nullable `key` and `holders` (issue IDs).
  `lock` includes `global` exclusion; `pool_capacity`, `global_capacity` and
  `deadline_lane` describe distinct slot limits. `fairness` names an earlier
  skipped contender protecting its keys. `coordinator`, `no_runner`,
  `missing_pool`, `invalid_request` and `recovery` distinguish other delays.
  Legitimate contention suppresses overdue warnings only for affected waits.
  A recovery warning is not permission to replay or unlock an operation.
- `order` is a one-based due scan order, not a reservation. The coordinator
  preserves each intake across refills; new contenders follow in priority,
  next-run instant and ID order. Reconciliation gets first access to its
  own fence. Unrelated work may start sooner. Future deadlines are not ETAs.

`trk queue schedule --json` returns the standard success envelope with this
`data` shape:

```json
{
  "at": "2026-11-21T18:02:11Z",
  "runner": null,
  "scheduler": {
    "global": {"used": 0, "limit": 2},
    "non_timer": {"used": 0, "limit": 1},
    "pools": {"build": {"used": 0, "limit": 1}},
    "counts": {"running": 0, "queued": 0, "scheduled": 0, "stalled": 0, "blocked": 0, "recovery": 0},
    "operations": [], "checks": []
  },
  "running": [],
  "queued": [],
  "scheduled": [],
  "stalled": []
}
```

`at` is the RFC 3339 snapshot timestamp. `runner` has the same shape and liveness
rules as `dashboard.queue_runner` above, or is null. `running`, `queued`,
`scheduled` and `stalled` are arrays of executable wait objects.
Manual waits are excluded.

Each object contains `issue` (issue ID), `repository_id`, `wait_id`, `gate`,
`phase`, `due`, `next_run_at`, `started_at`, `elapsed_ms`, `timeout_ms` and
`admission`. Elapsed time uses physical time, independently of `TRK_NOW`;
it is null for non-running checks.

Scheduled entries sort by `next_run_at`, then issue ID. Running entries use
admission order, and due entries use scan order. Without a live
runner, due gates are stalled and both `running` and `queued` are empty.
Future gates remain scheduled.

The command executes no conditions or cleanup and never acquires the queue lock.
Unlike plain `trk queue run --dry-run`, which previews only conditions due for
that pass and eligible cleanup, it includes future conditions and current
executions. Pretty output groups Running (elapsed time), Queued, Scheduled
(next-run time), and Stalled (no runner), with runner PID/host, busy/idle state,
next pass and pause above them.

## Queue run results

A normal single `trk queue run --json` pass returns data shaped like:

```json
{
  "busy": false,
  "results": [
    {
      "issue": "04kq7",
      "title": "Add claim leases",
      "result": "retry",
      "exit": 75,
      "timed_out": false,
      "duration_ms": 12,
      "state": "waiting",
      "next_run_at": "2026-11-21T18:07:11Z"
    }
  ]
}
```

Queue lifecycle results are distinct from `pending` / `satisfied` /
`needs_attention` observations and runner errors, stored in the exact
[gate result](#accepted-waits). Do not infer evidence from a synthetic exit
code, queue disposition or delivery status.

| `result` | Outcome |
| --- | --- |
| `passed` | Satisfied gate with valid completion evidence closed the issue as done. |
| `deferred` | Follow-up or repair awaits worker capacity (`wake.status: "deferred"`). The completed gate need not run again; no claim has been restored. |
| `pass_woken` | Satisfied gate restored the original claim for pending work and delivered the continuation; the issue remains claimed. |
| `pass_replaced` | Satisfied gate started a tracked replacement for pending work. |
| `pass_reopened` | Satisfied gate could not restore or deliver continuation; the issue reopened with evidence and pending work. |
| `retry` | Pending observation leaves the issue waiting for its next scheduled check. |
| `failed` | Attention or runner error reopened work rather than restoring its original session. |
| `woken` | Attention or runner error restored the original claim and delivered repair work. |
| `replaced` | Attention or runner error started a tracked replacement for repair. |
| `replacement_failed` | Replacement admission consumed the exact result, but launch did not confirm a start. Inspect the retained run and wake diagnostic before retrying. |
| `skipped` | Concurrent changes made the result inapplicable, so trk did not apply it; this can also occur during wake recovery. |

Normal results include `issue`, `title`, `result`, `exit`, `timed_out`,
`duration_ms`, `state` and `next_run_at`. Compatibility-shaped `exit` values
are `75` for pending, `1` for needs attention, `0` for satisfied and `null`
for runner errors. These are not process exit codes or handler evidence:
consult the exact structured gate result. Actual nonzero handler exits,
including 75, are runner errors, never pending observations.
Repair results include a bounded observation summary or runner-error diagnostic
in `output`. State and schedule are read
after processing, not a promise that another actor cannot change them.

`--dry-run` returns entries with `result: "would_run"`, `issue`, `title`, `gate`,
`reason`, `cwd`, `problem`, resolved `locks` (including mandatory identities),
`locks_defaulted`, `pool`, `pool_capacity` and `concurrency`. Pool fields are
nullable. The keys are pinned by the wait; limits are current installation
settings. `cwd` is the pinned handler directory, not an
ambient shell execution directory. The preview invokes no handler or provider,
restores no claim and performs no cleanup writes.
A busy queue is a successful result with `busy: true`, `holder` and `results`, not
a `busy` error. Optional `gc` describes the advisory cleanup pass and its errors.
A failed condition is also a **result**, not a command error: a completed pass exits
0 even if it reports `failed`, `woken`, or cleanup errors. Errors such as an
invalid explicit issue/condition request still use the error protocol below.

### Recorded executions

`trk dashboard --json` includes `condition_runs`, a persisted journal separate from
append-only issue activity. It retains the latest 100 completed executions across
the installation, ordered by descending `seq`, including retries and skipped/stale
runs. `--repo PATH` shows matching entries from that shared history, not 100
entries per checkout.
Every entry has `seq`, `issue_id`, `result`, `at` (completion timestamp, RFC 3339 UTC),
`duration_ms` (command execution time), `exit` (nullable compatibility value),
`timed_out`, `output` (bounded observation summary or runner-error diagnostic),
and `output_truncated`. This is not combined handler stdout/stderr.
The journal retains at most 100 records, each with a 4096-byte UTF-8 output tail.
Truncation is explicit; empty output is `""`. Dry runs and busy queue responses
do not create records. Historical entries are unchanged; runs from before this
journal was installed are not backfilled.

For a deferred wake, check `wake.status` separately from the gate observation.
Satisfied continuation wakes map to `woken`; satisfied gates that reopen for
an unavailable continuation map to `passed`. Attention and runner-error repair
wakes and confirmed replacement starts also use `woken`; the `wake.status`
distinguishes replacement from delivery to the original. These are queue
dispositions, not evidence outcomes.
The compatibility `exit` mapping above is not an actual handler process exit;
read the exact structured gate result for evidence. One-pass `queue run` results
retain the more specific result values above. The journal reflects the final
delivery/recovery outcome, not just the initial lifecycle transition.

Condition results may also include `wake`; recorded executions always expose nullable
`wake` (older records are null). It is independent of `result` and contains `status`,
`detail`, and nullable `next_action`. Status values are `not_requested`, `delivered`, `queued`, `deferred`,
`missing_terminal`, `unknown_host`, `nonlocal_host`, `gone_terminal`,
`launcher_unavailable`, `send_unavailable`, `liveness_unknown`, `wake_cap_exhausted`,
`delivery_failed`, `replacement_started`, `replacement_failed`, and `stale`.
`deferred` means the wake is waiting for worker capacity. While a continuation
is queued, `waiting.resumption` identifies its source: `gate`, `human` or `chat`.
This is neither delivery nor a claim. A queued human or chat request has
`data.outcome: "queued"`; do not confuse it with a historical inbox status.
Historical `queued` records durable inbox intent, never acknowledgement or
completion. Inspect `trk runs ID --json` → `data[].delivery.inbox` for later
consumption and settlement; a restored claim can still expire.
Dashboard issues expose nullable `wake` from the latest diagnostic applicable to
their lifecycle revision. Non-stale attempted wakes also append a structured note
with `payload.wake`, a human-readable body, and `payload.revision`; stale outcomes
remain in execution history without creating attention on a newer lifecycle.

## Errors and process exits

After CLI argument parsing, command errors in JSON and JSONL modes are written to
**stdout** with the same schema version:

```json
{
  "ok": false,
  "schema_version": 14,
  "error": {
    "code": "blocked",
    "message": "9xaj2 is blocked by 04kq7",
    "issue": "9xaj2",
    "blocked_by": ["04kq7"],
    "hint": "complete the required blockers as done, or remove the edge with `trk dep remove`"
  }
}
```

`code` and `message` identify the error. `issue` and `hint` are optional, and
code-specific detail keys (for example `blocked_by`, `claimant`,
`allowed` or `problems`) are merged into the error object. Do not assume that
every failure supplies a hint or issue ID.

| Exit | Meaning | Error codes |
| --- | --- | --- |
| 0 | Successful command/result | No error code. |
| 1 | Internal or compatibility error | `internal`, `db_corrupt`, `newer_database`, `unsupported_database` |
| 2 | Usage error or ambiguous reference | `bad_args`, `bad_query`, `ambiguous_reference`; parser failures have no envelope or error code. |
| 3 | Not found | `not_found`, `not_installed` |
| 4 | Validation failure | `invalid_field`, `invalid_state`, `cycle`, `config_invalid` |
| 5 | Conflict or claimant restriction | `claimed_by_other`, `not_claimant`, `blocked`, `busy`, `not_permitted` |

Argument-parser errors occur before the renderer exists: unknown options,
missing required CLI arguments and invalid option values use the parser's
stderr text and exit 2, with empty stdout even with `--json`. For example,
`trk resume 04kq7 -m "continue" --json` uses the removed `-m` option and
produces a usage diagnostic, not an `ok: false` envelope. A human can instead
use `trk resume 04kq7 --message "continue" --json` or give the message as a
positional argument. Help/version output is also not a JSON envelope.

Keep these parser failures distinct from domain errors after parsing, such as
`bad_args` or `not_found`, which still use the stdout error envelope above.
Check the process exit status and keep stdout and stderr separate: when stdout
is empty on failure, read stderr rather than trying to parse an envelope.
Empty stdout alone is not a failure (`queue log` can succeed without output).
Pretty-mode command errors go to stderr. Warnings and diagnostics can appear
on stderr separately from a valid stdout JSON document.

Implementation: [renderer](https://github.com/rodrigosetti/trk/blob/main/crates/trk-cli/src/render.rs),
[read models](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/view.rs),
[queue runner](https://github.com/rodrigosetti/trk/blob/main/crates/trk-cli/src/check.rs),
and [error codes](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/error.rs).

## Schema 6 migration

Historically, schema 6 renamed check-oriented fields to queue-oriented names.
Current clients must use schema 9's accepted `manual`/`gated` wait model, not
historical `waiting.check` or `waiting.condition` fields. `queue_runner` and
`condition_runs` retain their public journal spellings. `next-run` remains a
sort/filter/projection key for the live `waiting.next_run_at`; it is not the
immutable acceptance schedule. There is no `condition` projection alias.
