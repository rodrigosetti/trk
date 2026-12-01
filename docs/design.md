# Design and state model

`trk` is a local issue tracker and agent launcher in one Rust binary. Each project
owns a SQLite database in `.trk/`; there is no global issue registry. Humans use
the CLI and dashboards. Sessions launched for an issue use its per-issue MCP
server, so their tracker context and tools stay focused on that issue.

An **agent** is instructions plus tools; a **harness** runs the agent; a
**launcher** provides its terminal/session. Types route issues to agents, choose
whether a run uses an issue worktree, and may supply optional task-specific guidance.
They do not introduce different state machines or custom issue fields.

## Goals and boundaries

- Keep the model small: four states, one blocker relationship, attributed claims.
- Keep project state local and configuration portable, without registering projects.
- Preserve the history of decisions and handoffs as append-only events.
- Treat completion as delivered work: landed repository changes, an answered research
  question, or a verified service operation with a record. Awaiting merge, review
  or a decision is waiting, not done. Waiting does not count as completed blocker work.
- Return failed conditions as actionable work, with evidence, rather than silently retrying
  errors forever.
- Share domain rules across CLI, MCP and the queue runner through `trk-core`.

There are no configurable workflows, issue hierarchies, network synchronization,
networked multi-user service or web issue editor. Types do not require evidence on
close: completion requirements belong in instructions and conditions, not a built-in
review/CI model. External status is read by conditions when needed, not mirrored into
issue fields. Conditions and agent identities are not security sandboxes.

Type guidance is optional inline MiniJinja text in `types/<name>.toml`, rendered
with the agent instruction context and appended under `## Type guidance`. It can
include shared prompt templates rather than duplicating agent definitions. An
explicit `--agent` override changes the selected agent but retains the issue type's
guidance. Absent guidance leaves existing prompt output unchanged.

Types resolve project-over-user as whole files, not merged fields; included templates
use that same project-first search order. Guidance provenance identifies the resolved
type file as `types/<name>.toml#guidance` and records included templates. Agent check
validates every routed type with a sample issue in addition to its representative
agent context; preview and run dry-run expose the rendered result and sources.
See [type guidance](configuration.md#type-guidance) for configuration examples.

Both install presets (`local` and `github`) seed `change` and `bug` through
`implementer` in issue worktrees inside Git (session directories outside Git), `research` through `researcher` without a
worktree, and `ops` through `operator` without a worktree or type guidance.
Operations cover deploys, rollbacks, migrations, credential rotation and incident
investigation on running services. The operator has default built-in tools
(full shell), shared tracker rules and no landing recipe. Projects can add cloud
or observability MCP servers; none are enabled in the seed.

The operations contract lives in the operator instructions: establish and note
current state, note each state-changing command before running it, then verify
and note evidence. Destructive or irreversible actions require asking the user
in the session and proceeding only on their authorizing answer, not a trk `wait`.
Repository code/config fixes become follow-up `change` issues rather than edits.
The deliverable is the operation plus its record; `close` records the outcome.

Both presets also seed `trk_config` through its dedicated full-shell agent without
a worktree. It verifies the project's primary checkout is on `main`, edits only
project-local trk configuration, and requires `trk agent check --json` to pass
before committing or closing as done. Only changed tracked configuration is
committed; ignored local-only settings need no commit. It records validation and
any commit, then closes directly without a landing recipe, wait, merge or PR.
Source and built-in preset changes remain `change` issues.

## Issues, readiness and blockers

An issue has a required title, Markdown description, priority (`P0` urgent through
`P3` low; default `P2`), and required routing type (configured default, otherwise
`change`). Notes are history events, not a mutable description extension.
The system owns state, close reason, waiting metadata, authorship and timestamps.

IDs have the form `<prefix>-<random lowercase base32 suffix>`. New suffixes start
at three characters and lengthen on collisions. The prefix is configurable;
changing it does not rename existing issues. Unique ID/suffix prefixes may be
used in the CLI; ambiguous matches fail rather than selecting an issue arbitrarily.

Links are issue-owned HTTP(S) pointers with optional single-line labels of at most
40 characters. Their URL is the key: adding it again updates its label. Links
survive claims, waiting and reopening. `trk` stores and displays them but does not
fetch their targets or interpret pull requests.

**B is blocked by A** is the only blocker relationship. The graph must be acyclic,
including no self-edges. Each issue governs its incoming blockers with `blocker_mode`:
`all` (the default) requires every blocker to finish as done; `any` requires one.
Only state `closed` with close reason `done` counts; abandoned blockers never do.
No blockers satisfies either mode. Readiness means **open and the blocker mode
satisfied**. One done and one abandoned blocker satisfy `any`, but not `all`;
all abandoned leaves either mode blocked. Reopening a done blocker recomputes
readiness. Sibling blockers are never automatically closed or abandoned.
Priority ranks eligible work and cannot bypass blockers. The default ready/list
order is priority, creation time, then ID; explicit or saved-view sorting may override it.

Reviews, decisions and milestones are ordinary issues with descriptions and
blocker edges. A follow-up records its originating issue in the create event;
it is not a parent/child hierarchy or an implicit blocker.

## States and transitions

| State | Meaning |
| --- | --- |
| `open` | Unclaimed; eligible for claiming only when ready |
| `claimed` | Exactly one active claim |
| `waiting` | No active claim; waiting on a condition or a person |
| `closed` | Finished with reason `done` or `abandoned` and a closing timestamp |

| From | To | Cause |
| --- | --- | --- |
| `open` | `claimed` | Claim a ready issue |
| `claimed` | `open` | CLI or MCP release, lease expiry, or reap of a confirmed-gone local session |
| `claimed` | `waiting` | Claimant waits with a reason, condition, or both |
| `claimed` | `closed` | Claimant closes as `done` or `abandoned` |
| `open` or `waiting` | `closed` | Human closes without an active claim |
| `waiting` | `waiting` | Condition returns 75, or a human replaces its waiting settings |
| `waiting` | `claimed` | A successful condition with `on_pass: wake` or a failed condition restores its eligible live session, a human authorizes CLI resume, or the same waiting agent reports an actual human chat reply through MCP resume for an enabled conditionless wait |
| `waiting` | `open` | A successful or failed condition cannot wake its session, or restored-claim delivery fails |
| `waiting` or `closed` | `open` | Human reopens |
| `waiting` | `closed` | Condition passes with default `on_pass: close`, or passes again after a successful pass wake |

Only a human can use `--force` on `release`, `close`, or `wait` to override another
actor's claim; the override is recorded. In contrast, `claim --force` can replace
the claimant for humans or agents, subject to existing launched-session identity
protections. It also replaces one's own claim without changing `claimed` state,
creating a fresh claim and resetting `wake_count`. Without force, claiming one's
own active claim is idempotent.
Reopening clears closure/waiting metadata; closing clears waiting metadata.
Closing an issue does not delete it.

### Waiting holds no claim

Entering waiting ends the claim with reason `waiting`. A condition is initially
due immediately and subsequently scheduled at its interval. No condition means the
issue waits for a human rather than polling. The exit-code contract is deliberately
small:

- **0:** close as `done` by default; per-wait `on_pass: wake` instead restores the
  same eligible live session's claim with a fresh lease for the pending wait reason.
- **75:** remain waiting and schedule another condition; no history event or
  `updated_at` change is generated.
- **Anything else, including timeout:** record the failure and output tail, then
  restore the original eligible session or reopen the issue.

`on_pass` defaults to `close`; `wake` requires a condition. A successful pass wake does
not consume the failure-wake budget or change `wake_count`, even when `[queue] max_wakes = 0`.
The session finishes the pending work and explicitly closes; a subsequent passing condition closes normally,
and a second pass-wake request may be refused. Unavailable restoration or delivery
reopens with a note that the condition passed and its wait reason is still pending.
Expiry of the restored claim's lease also opens with a pending-work note. Until
closure as done, this blocker does not count toward dependent readiness. Direct close retains best-effort notification.

Automatic restoration requires a confirmed-live terminal on the known local claim
host and the original pinned launcher's send operation. Failed-condition restoration
also requires remaining automatic wake budget. Terminal liveness is separate from MCP liveness: a dormant MCP connection
does not make a terminal dead, but must reconnect with the same identity before
using tools. Unknown or remote liveness does not authorize restoration.

A restored claim has a fresh lease and preserves actor, worktree, host, agent,
terminal and launcher. Failed-condition restoration increments persistent `wake_count`,
even if message delivery fails; successful pass wake does not. Waiting preserves the
count; a fresh explicit claim, including stealing, resets it; an idempotent claim by
its claimant does not. Human-authorized CLI resume and agent-reported chat resume
neither increment nor reset it. Failed delivery ends
only the exact restored claim, never a replacement claim or subsequent session
state. Successful delivery is not proof that an agent read or executed a request.

See [Waiting and queue](waiting-and-queue.md) for scheduling, wake limits,
human CLI resume, same-session chat resume, failure recovery and landing recipes.

## Actors, claims and permissions

Actors are `human:<email>` or `agent:<harness>:<session-id>`. The agent session ID
is everything after the second colon, kept verbatim; `trk run` mints a UUID before
launch. An agent may record the human it acts on behalf of. CLI actor selection
uses `--as`, then `TRK_ACTOR`, then configured human identity.

Claim creation and the transition to `claimed` are atomic. A partial unique index
permits at most one active claim per issue, and core maintains the stronger
invariant: **an issue is claimed if and only if it has an active claim**. Claims
retain their actor, timestamps, optional lease, worktree/host and session routing
metadata after the claim ends. Historical storage release reasons remain `closed`, `waiting`, `unclaimed`,
`expired` and `stolen`.

Agent claims have a default 30-minute lease; human claims have none by default.
Explicit renewal, the running MCP server and claimant writes renew leases.
Lease expiry is processed at the start of write transactions, ending their
claims and reopening issues without a lease daemon. A live terminal does not
prevent lease expiry when MCP renewal stops.

Core enforces agent authorization for the CLI as well as MCP:

- Ordinary issue edits and lifecycle actions require the agent's active claim.
- A **waiting session** is the latest claim's actor only while the issue remains
  waiting and that claim ended with storage reason `waiting`. It has no lease or active claim.
- Its remaining access is notes, links and follow-up creation, plus receiving
  messages. It cannot close, wait again or release without a restored claim.
- Closing, reopening or a replacement claim ends the old waiting session's access.
- Follow-ups may be created only from the agent's active or waiting session.
  Blocker edits require an active claim on at least one endpoint.
- Only a human may authorize CLI resume. For a conditionless wait with `[wait] chat_resume`
  enabled (default), the same waiting agent may instead report an actual unmarked
  human chat reply, verbatim, through MCP `resume`. That report restores its claim;
  it is attributed to the agent, not recorded as human authorization.
- Chat resume transactionally requires the issue in the waiting state, no active claim,
  no condition, and the latest waiting claim belonging to the caller. It restores the
  original metadata with a fresh lease, without terminal probing or delivery.
- Condition waits and disabled chat resume refuse this path with `not_permitted`
  and the human `trk resume` hint; chat resume cannot bypass `[queue] max_wakes`.
  Agents must not impersonate a human or treat tracker deliveries as chat replies.

Actor identifiers are attribution and application policy, not authenticated
operating-system identities. A harness that can reach the database or select a
human identity is not hard-isolated by these rules. Hard isolation requires an
execution environment where the database is inaccessible. See
[Agent sessions](sessions.md) for the MCP interface and session lifecycle.

## History

Domain changes and notes append attributed, UTC-timestamped `event` rows. Notes
use `op = 'note'`; correcting one appends a new note with `amends` pointing to the
previous note. SQLite triggers reject event updates/deletes and issue deletion.
This is an application-level append-only record, not cryptographic tamper evidence
against someone controlling the database file.

Lifecycle events include creation, edits, claim starts/ends, waiting, condition outcomes,
closure, reopening and blocker changes. Link changes use `set` events. Passing
or failing conditions record an outcome and the transition they cause; exit 75 only
updates scheduling metadata to avoid flooding history. Failed conditions retain the
command and the last 4 KiB of output in a note for the next turn.

Chat resume records a distinct `resume_chat` event with
`{message, resumed_from, claim}` and an agent-attributed note beginning
`Session reported a human reply in chat:`. The required message must be nonempty
after trimming but is stored verbatim. Human CLI resume retains separate human
authorization and delivery records, distinguishable in `trk show` and the dashboard.

## Architecture and storage

`trk-core` owns domain rules and the `Store` write path. `trk-cli` implements human
interfaces, project resolution, launch orchestration and the queue runner;
`trk-agent` defines and executes agent tools and renders launch instructions;
`trk-mcp` exposes a per-issue server and renews its claim. See
[Development](development.md) for the crate layout and contributor commands.

Project `.trk/` contains `trk.db`, configuration/resources, worktrees, session
scratch files and condition logs. Optional user configuration has no issue database or
session state. Settings merge **built-in defaults < user < project**; agent, type
and prompt files resolve project-first then user by filename without merging
contents. See [Configuration](configuration.md) for paths and precedence details.

Project discovery uses explicit `--dir`/`TRK_DIR` first. Otherwise it searches
ancestors for `.trk/trk.db` within the current checkout. In a linked worktree it
also searches the corresponding path and ancestors in the primary checkout, so
nested projects resolve correctly. The fallback is the primary Git checkout root,
or the current directory outside Git. Normal commands require an installed database
and configuration; they never implicitly create a new project database.
Launched MCP sessions and conditions receive `TRK_DIR` to preserve project identity.

### Transactions and condition ownership

- Connections use WAL, `synchronous=NORMAL`, foreign keys and a five-second busy
  timeout. Reads use deferred transactions.
- A core write runs in one `BEGIN IMMEDIATE` transaction: register the actor,
  process lease expiry, validate permissions/invariants, mutate rows and append
  events, then commit. Failure rolls it back; core dry-run writes also roll back.
- Conditions execute outside database transactions. Queue locking, durable process-group
  registration and result recording are separate transactions. A spawned shell
  cannot execute its condition until its group has been durably registered.
- The queue serializes conditions, including merges. Shell exit, timeout and runner
  interruption stop remaining group members and reap the shell before releasing
  ownership. Cleanup failure retains the lock; interruption leaves the issue
  waiting without recording a partial condition outcome.
- Crash recovery takes over only when the same-host runner and its live group
  members are gone. Unknown ownership fails closed. Conditions must not detach from
  their process group.
- Results validate the waiting command and lifecycle revision before changing an
  issue. Stale results cannot overwrite a newer wait or claimant change.
- Commands can run again after a crash between execution and result recording:
  conditions must be non-interactive and repeat-safe, not assume exactly-once execution.

Normal read/write opens apply migrations using SQLite `user_version`; a database
newer than the executable is refused, not downgraded or reset.
`trk dashboard --json --wait-change ETAG` opens read-only, requires the current
schema and never migrates it; use `trk list` or `trk install` to migrate first.
Running MCP servers require an explicit compatible restart after an upgrade.
Backups use `VACUUM INTO` for a consistent copy.

### Data model

The migration baseline is
[`schema_v1.sql`](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/schema_v1.sql);
it and the ordered migrations in
[`store.rs`](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/store.rs)
define the current database.
[`schema.sql`](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/schema.sql)
is a current-schema snapshot for reference, not the migration baseline:

| Table | Purpose |
| --- | --- |
| `harness`, `actor` | Actor identities, delegation and session metadata |
| `issue` | Authored fields, lifecycle/waiting metadata, timestamps and wake count |
| `dep` | Directed blocker edges (`src` blocks `dst`) |
| `link` | Current issue URLs and labels; changes remain in events |
| `claim` | All claims, including ended claims and pinned launcher identity |
| `event` | Append-only attributed history with JSON payloads |
| `check_lock` | Serialized queue lock holder and active process group |
| `search` | FTS5 index of titles, descriptions and notes |

Views expose `note`, `active_claim`, `issue_view` (with claimant/lease) and `ready`.
SQLite enforces foreign keys, valid states/priorities/reasons, closure consistency,
one active claim, valid event JSON and append-only history. Core additionally
enforces transitions, claim/state equivalence, authorization and acyclic blockers.
Not every invariant is a database constraint: direct SQL writes are not a supported
alternative to core operations.

## Trust boundary

Conditions are shell commands, potentially written by an agent and executed later,
unattended, with the invoking user's privileges. They run outside any sandbox the
harness may have used. Process-group ownership prevents overlapping managed
conditions; it does not sandbox commands or protect files and credentials. `trk queue run`
runs only when started by the user; inspect the full command in `trk show` or the
queue with `trk queue run --dry-run` before execution.

Project and user configuration are trusted executable inputs, including launcher
commands and templates; there is no separate trust boundary between those layers.
External-service credentials, permissions, query failures and status interpretation
belong to the condition command. `trk` interprets its exit code, not PR, CI or review
semantics.
