# Design and state model

`trk` is a local issue tracker and agent launcher in one Rust binary. One user
installation owns a SQLite database, an issue graph, a dashboard and a waiting
queue. An issue may belong to one Git checkout or to none. Humans and agents
use the same CLI; managed and unmanaged agents share the trk skill. A launched
session is responsible for its assigned issue, not restricted to it.

An **agent** is instructions plus tools; a **harness** runs the agent; a
**launcher** provides its terminal/session. Explicit catalog routes bind issue
types to agents and workflows. Types define named text fields and contract prompts;
workflows select worktree and delivery policy without changing the issue state machine.

## Goals and boundaries

- Keep the model small: four states, one blocker relationship, attributed claims.
- Keep state local and configuration portable, without registering repositories.
- Preserve the history of decisions and handoffs as append-only events.
- Treat completion as delivered work: landed repository changes, an answered research
  question, or a verified service operation with a record. Awaiting merge, review
  or a decision is waiting, not done. Waiting does not count as completed blocker work.
- Return failed conditions as actionable work, with evidence, rather than silently retrying
  errors forever.
- Share domain rules across CLI and the queue runner through `trk-core`.

There is no network synchronization or networked multi-user service. The paired web
console can edit issues and authorize execution as the configured local operator.
Completion requirements belong to the selected workflow and its instructions.
Agent identities and instructions are not security sandboxes.

The installation manifest and any selected repository manifest must declare
`schema = 2`. Resources come from explicit imports and bundle-local prompts,
not directory searches. An absent repository manifest means inheritance; an
invalid one fails operations needing that catalog, not unrelated work or global
reads. Agent preview and run dry-run use the same compiler as real launches.
`trk agent check` inspects declared exports, including inactive resources; add
`--repo PATH` to check a checkout's effective catalog. See
[configuration](config-schema-2.md) for resource and prompt contracts.

Both built-in compositions (`local` and `github`) activate eleven types. The
seven repository-change types require a checkout and use the implementer and
an issue worktree. Opt-in review also requires a checkout but delivers findings.
Research, plan and ops use the primary checkout when associated, otherwise
isolated session scratch; none receives a branch landing recipe.
Operations cover deploys, rollbacks, migrations, credential rotation and incident
investigation. The operator has full shell access; no extra MCP servers are enabled.

The operations contract lives in the operator instructions: establish and note
current state, note each state-changing command before running it, then verify
and note evidence. Destructive or irreversible actions require asking the user
in the session and proceeding only on their authorizing answer, not a trk `wait`.
Repository code/config fixes become follow-up `change` issues with an explicit
`--repo PATH`, not edits under the operations claim.
The deliverable is the operation plus its record; `close` records the outcome.

Both compositions also route `trk_config` through its dedicated full-shell agent
without an issue worktree. Only the selected manifest is a write target. The
agent validates it with `trk agent check` and representative previews, recording
unavailable contexts. User changes run from scratch, require checking all
accessible affected catalogs and are never committed. Repository changes require
the primary checkout on the configured base; commit only changes to an already
tracked manifest. Close directly without a landing recipe.
Source and built-in preset changes remain `change` issues.

## Issues, readiness and blockers

An issue has a required title, named text answers (or a retained historical
description), priority (`P0` urgent through `P3` low; default `P2`), and required
routing type. Notes are history events, not a mutable description extension.
The system owns state, close reason, waiting metadata, authorship and timestamps.

IDs have a random part, initially five characters from
`0123456789abcdefghjkmnpqrstvwxyz`. New repository issues prepend the primary
checkout's [project slug](issues.md#issue-ids); independent issues do not.
Uniqueness applies to the full ID; repeated collisions lengthen the random
part. Use the exact ID, including leading zeroes: `trk show api-04kq7`, JSON
`"api-04kq7"`, and `#api-04kq7` in prose. The stored repository association,
not the slug, determines ownership. Offline import assigns fresh IDs and
records source-qualified mappings; use `trk import lookup OLD_ID --source TOKEN`.

Creation, including follow-ups, starts **without a repository**, even in Git
or a managed session. `--repo .` or `--repo PATH` explicitly associates a checkout.
Types require, permit or forbid association; the standard defaults are `research`
without a repository and `change` with one. On edit, omission preserves the
association. Reassignment (`--repo PATH`) or detachment (`--clear-repo`) requires
open, unclaimed work without conflicting execution resources. The destination
catalog, type and answers must agree before the edit commits. Neither the ID
nor historical runs change.

Links are issue-owned HTTP(S) pointers with optional single-line labels of at most
40 characters. Their URL is the key: adding it again updates its label. Links
survive claims, waiting and reopening. `trk` stores and displays them but does not
fetch their targets or interpret pull requests.

Epics and dependencies span the installation. `trk list`, `trk ready` and the
dashboard start with all matching issues. `--repo PATH` restricts a view, not the
graph; `trk list 'repo=none'` selects unassociated work. A blocker outside a view
can still prevent a claim inside it. No other database participates in readiness.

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

Reviews, decisions and milestones are ordinary issues with named answers and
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
| `claimed` | `open` | CLI release, lease expiry, or reap of a confirmed-gone local session |
| `claimed` | `waiting` | Claimant accepts a manual wait or an eligible named gate with a reason |
| `claimed` | `closed` | Claimant closes as `done` or `abandoned` |
| `open` or `waiting` | `closed` | Human closes without an active claim |
| `waiting` | `waiting` | Gate observation is pending, a human replaces the accepted wait, or a continuation awaits worker capacity |
| `waiting` | `claimed` | Gate follow-up, repair, human CLI resume or an eligible direct chat reply restores the original claim's authority or starts an authorized replacement when capacity permits |
| `waiting` | `open` | Gate follow-up or repair cannot restore its session, or delivery to the exact restored claim fails |
| `waiting` or `closed` | `open` | Human reopens |
| `waiting` | `closed` | A satisfied completion gate supplies valid bound evidence under its accepted close policy |

Only a human can use `--force` on `release`, `close`, or `wait` to override another
actor's claim; the override is recorded. In contrast, `claim --force` can replace
the claimant for humans or agents, subject to existing launched-session identity
protections. It also replaces one's own claim without changing `claimed` state,
creating a fresh claim and resetting `wake_count`. Without force, claiming one's
own active claim is idempotent.
Reopening clears closure/waiting metadata; closing clears waiting metadata.
Closing an issue does not delete it.

### Waiting holds no claim

Entering waiting ends the claim with reason `waiting`. Accepted waits have one
of two kinds: `manual`, with no executing handler, schedule or result, and `gated`,
with a pinned named definition, typed inputs, trusted context and schedule. Manual
waits cannot execute through `--all` or an explicit queue ID. Custom gates use
the same catalog and protocol as standard gates. An accepted wait records the
issue's checkout identity or null. A timer needs no Git association; branch
completion requires the recorded issue worktree and bound landing evidence.

Handlers return `pending`, `satisfied` or `needs_attention` observations;
execution/protocol failures are separate runner errors. Pending preserves waiting.
Satisfied completion requires the selected landing's bound evidence; a satisfied
prerequisite instead restores pending work. Accepted wait identity/revision,
observation evidence, lifecycle disposition and delivery are separate records.
Stale results cannot mutate a newer wait or claim.

Successful follow-up is one-shot per original session across gates and does not
consume the failure-wake budget, even with `[queue] max_wakes = 0`. Only explicit
human `resume --allow-pass-wake` grants one further follow-up. Ordinary resume
does not replenish it. Unavailable restoration or delivery reopens pending work,
never converts it to completion. Until closure as done this blocker is not done.

Automatic restoration requires a confirmed-live terminal on the known local claim
host and the original pinned launcher's send operation. If the original tracked
local session is confirmed gone, `[queue] start_if_gone` (default `true`) permits
a replacement subject to normal admission, worker ownership and capacity. Unknown
or remote liveness, missing routing and failed delivery do not permit replacement.
Automatic repair requires remaining failure-wake budget in either case.

A restored claim has a fresh lease and preserves actor, worktree, host, agent,
terminal and launcher. Failure restoration or replacement reservation increments
persistent `wake_count`, even if delivery or launch fails; successful pass wake
does not. Waiting and automatic replacements preserve the budgets. A fresh
explicit claim, including stealing, resets `wake_count`; an idempotent claim by
its claimant does not. Human-authorized CLI resume of the original session and
agent-reported chat resume neither increment nor reset it. Failed delivery ends
only the exact restored claim, never a replacement claim or subsequent session
state. Successful delivery is not proof that an agent read or executed a request.

See [Waiting and queue](waiting-and-queue.md) for scheduling, wake limits,
human CLI resume, same-session chat resume, failure recovery and landing recipes.

## Actors, claims and permissions

Actors are `human:<email>` or `agent:<harness>:<session-id>`. The agent session ID
is everything after the second colon, kept verbatim; `trk run` mints a UUID before
launch. An agent may record the human it acts on behalf of. CLI actor selection
uses `--as`, then `TRK_ACTOR`, then configured human identity.

Managed agents retain their inherited `TRK_HOME`, `TRK_ACTOR`, `TRK_RUN_ID` and
authority generation. Unmanaged agents establish a
stable `agent:<harness>:<session-id>` through `TRK_ACTOR` or per-command `--as`
before using the CLI; the configured human fallback does not identify the agent.
Use the real harness and a unique session identifier, retained for the session.
Agent-issued commands, including human-requested creation, remain agent-attributed.

Claim creation and the transition to `claimed` are atomic. A partial unique index
permits at most one active claim per issue, and core maintains the stronger
invariant: **an issue is claimed if and only if it has an active claim**. Claims
retain their actor, timestamps, optional lease, worktree/host and session routing
metadata after the claim ends. Historical storage release reasons remain `closed`, `waiting`, `unclaimed`,
`expired` and `stolen`.

Agent claims have a default 30-minute lease; human claims have none by default.
Explicit CLI renewal and claimant writes renew leases.
Lease expiry uses stored deadlines across the installation at the start of write
transactions, ending expired claims and reopening issues without a lease daemon.
A live terminal does not prevent expiry. Managed sessions renew automatically;
use `trk renew ID --json` for long-running ordinary claims. Only the original
live supervisor with matching process, run and generation evidence can recover
an eligible expired managed claim; a new claim is not a recovery mechanism.

The assigned issue is responsibility, not a permissions boundary. Agents use the
same CLI for reading and maintaining related issues, notes, links, blockers and
follow-ups. Claims coordinate ownership; do not steal another actor's claim or
switch identities to bypass lifecycle safeguards.

Human-authorized `trk resume ID --message "decision"` is distinct from an agent's
`trk resume ID --chat-reply --message "verbatim human reply"`. Chat resume works
for either wait kind unless disabled by the deprecated `[wait] chat_resume = false`.
It requires no active claim, the original waiting actor/run, and no conflicting
execution. Immediate chat restoration needs no terminal delivery. When worker
capacity is full, the report queues without authority; the server delivers the
continuation after admission with a fresh claim and lease. Chat resume
supersedes the accepted wait without satisfying a gate
or changing wake limits. Only a direct unmarked human reply in that session
qualifies; tracker deliveries, notes, condition output and agent text do not.

Actor identifiers are attribution and application policy, not authenticated
operating-system identities. A harness that can reach the database or select a
human identity is not hard-isolated by these rules. Hard isolation requires an
execution environment where the database is inaccessible. See
[Agent sessions](sessions.md) for the shared CLI interface and session lifecycle.

## History

Domain changes and notes append attributed, UTC-timestamped `event` rows. Notes
use `op = 'note'`; correcting one appends a new note with `amends` pointing to the
previous note. SQLite triggers reject event updates/deletes and issue deletion.
This is an application-level append-only record, not cryptographic tamper evidence
against someone controlling the database file.

Lifecycle events include creation, edits, claim starts/ends, accepted waits, gate
dispositions, closure, reopening and blocker changes. Link changes use `set`
events. Durable gate results retain the exact accepted wait, attempt, observation
or runner error separately from scheduling and delivery. Repair and continuation
notes preserve the immediate result and pending work for the next turn.

Chat resume records a distinct `resume_chat` event with
`{message, resumed_from, claim}` and an agent-attributed note beginning
`Session reported a human reply in chat:`. The required message must be nonempty
after trimming but is stored verbatim. Human CLI resume retains separate human
authorization and delivery records, distinguishable in `trk show` and the dashboard.

## Architecture and storage

`trk-core` owns domain rules and the `Store` write path. `trk-app` defines typed
operations. `trk-cli` contains the client, local server, embedded console and
offline maintenance commands; `trk-agent` prepares harness launches. Online
requests use the [local API](json.md#local-api), including cold one-request
service. Incompatible owners are errors, not a reason to bypass the socket.
One local scheduler resumes enabled work at server startup. Browser connections
do not own it. Sessions and gate execution remain in separate processes.

`trk install` initializes `~/.trk` (or the installation selected by `TRK_HOME`)
once, from any directory, without requiring Git or a launcher. It is separate
from installing the binary. The home contains `config.toml`, `trk.db`, `sessions/`,
`checks/`, `queue.log` and, by default, `worktrees/`. Ordinary commands neither
create a missing database nor search the checkout or its ancestors for one.
Managed sessions retain the resolved absolute `TRK_HOME`.

Selecting a path resolves its Git checkout, including from a subdirectory or
linked worktree. Linked worktrees share the primary checkout's identity and
optional `.trk/config.toml`; separate clones remain distinct even with the same
remote. Settings resolve **built-in defaults < user < selected repository** for
keys that permit overrides. Identity, lease, chat resume, queue, capacity, skill
and worktree-root settings are user-only. Imports and prompts stay anchored at
their declaring manifests. See [Configuration](configuration.md).

Commands on existing IDs use the stored association, never a checkout inferred
from the invoking directory. Each run records its workspace: for example,
`worktrees/<repository-id>/<issue-id>` under the home for default Git worktrees
or `sessions/<run-id>` for independent research. A missing or replaced checkout
is not a reason to substitute another one. After a physical move, use
`trk repo move OLD_PATH NEW_PATH` for the same checkout when quiescent;
`trk repo list` is an inventory, not an admission list. Cleanup verifies recorded
ownership rather than guessing from a path or today's settings.

One human-controlled queue runs compatible gates concurrently across repositories
and independent work. Each attempt uses its accepted context, not the queue
starter's checkout, verification command or launcher. User workers can select
global ready work; a repository worker is limited to that checkout. Workers
and launcher destinations retain their scope even when names coincide.

### Transactions and condition ownership

- Connections use WAL, `synchronous=NORMAL`, foreign keys and a five-second busy
  timeout. Reads use deferred transactions.
- A core write runs in one `BEGIN IMMEDIATE` transaction: register the actor,
  process lease expiry, validate permissions/invariants, mutate rows and append
  events, then commit. Failure rolls it back; core dry-run writes also roll back.
- Blocker prerequisites observe the live graph in the same transaction as
  acceptance or the relevant change. Pending waits have no due time. The queue
  rechecks the predicate before restoring a claim or reserving a replacement.
- Executable handlers run outside database transactions. Queue locking, durable
  process-group registration and result recording are separate transactions.
- Queue admission bounds concurrency and serializes conflicting landings. Timeout and runner
  interruption stop owned process-group members before releasing ownership.
  Uncertain ownership retains the lock; interrupted work remains recoverable.
- Results validate the accepted wait identity, revision and attempt before
  changing an issue. Stale results cannot overwrite a newer wait or claimant.
- Local publication uses a durable journal and matching receipt to reconcile an
  interrupted attempt. Observation replay is not unconditional permission to
  repeat side effects; handlers must follow their declared replay contract.
- Explicit queue IDs and `--all` may observe a timer early without changing its
  deadline, but cannot bypass an isolated script's retry schedule. Interrupted
  isolated attempts recover the same attempt's receipt without resubmitting code;
  completed evidence is reused for delivery, not executed again.

The per-user storage boundary is SQLite version **32** with application ID
`TRKU`, upgraded from **30 or 31** after [offline review](install-upgrade.md#server-cutover).
Ordinary opens, read-only observers, install and upgrade admission check
the installation identity and layout. Project versions through 29 are not
earlier installation versions. Keep their matching binary and complete backups;
they require explicit offline import, never an in-place upgrade. A human
reviews and activates a verified candidate, with rollback guarded against
discarding new writes. See [Install and upgrade](install-upgrade.md).
Configuration grammar 2 and JSON output versions are independent.

### Data model

[`schema.sql`](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/src/schema.sql)
and the queue and work binding migrations initialize fresh databases at the current storage identity.
The frozen [project fixture](https://github.com/rodrigosetti/trk/blob/main/crates/trk-core/tests/fixtures/schema_v26.sql)
and forward steps through 29 exercise legacy layouts separately. No repository
is inferred by storage. A successful creation or explicit reassignment records
the resolved checkout in the same transaction. Discovery and failed filing do
not populate the inventory. Missing checkouts do not prevent historical reads.

| Table | Purpose |
| --- | --- |
| `harness`, `actor` | Actor identities, delegation and session metadata |
| `repository` | Stable random ID, canonical primary root and common directory, local Git identity, optional label and unavailability time |
| `issue` | Optional repository ID, authored fields, lifecycle/waiting metadata, timestamps and wake count |
| `run` | Original repository ID or null, checkout snapshot, workspace, branch, launcher and session authority |
| `import_source`, `import_mapping` | Snapshot fingerprint and source-qualified old keys, destination keys and original evidence bytes |
| `dep` | Directed blocker edges (`src` blocks `dst`) |
| `link` | Current issue URLs and labels; changes remain in events |
| `claim` | All claims, including ended claims and pinned launcher identity |
| `event` | Append-only attributed history, including protected references to previous and new repositories |
| `accepted_wait`, `gate_result`, `wait_delivery` | Immutable wait and observation snapshots, plus delivery tied to the exact claim and cause |
| `check_lock` | Exclusive coordinator, resume or cleanup ownership |
| `queue_execution` | Durable per-execution resource ownership, phase and child group |
| `search` | FTS5 index of titles, descriptions and notes |

Views expose `note`, `active_claim`, `issue_view` (with claimant/lease) and `ready`.
SQLite enforces foreign keys, valid states/priorities/reasons, closure consistency,
one active claim, valid event JSON and append-only history. Core additionally
enforces transitions, claim/state equivalence, authorization and acyclic blockers.
Not every invariant is a database constraint: direct SQL writes are not a supported
alternative to core operations.

## Trust boundary

Selecting a checkout **automatically trusts** its primary `.trk/config.toml`,
tracked or ignored, including for later launches and automation. No registration,
approval prompt or separate trust flag intervenes. Review unfamiliar checkouts
as you would before running their build tooling: configuration can supply
handlers, verification commands, launcher commands and templates. Discovery
and previews do not run configured commands.

Named executable gates run under their accepted, pinned execution contract.
Manual waits never execute. Ordinary handlers receive the installation's
`TRK_HOME` and inherit the runner environment except managed actor/run/authority
and Git context variables. Process-group ownership prevents overlapping managed
execution, not host access.
Isolated script transports and result handlers instead receive only a fixed
system PATH. The operator separately enforces guest isolation and keeps broker
credentials outside the guest; clearing an environment does not create a sandbox.
Inspect `trk gates --issue ID`, accepted evidence in `trk show ID`, and the queue
preview before enabling a watcher. Custom gates remain available through the
same typed protocol; raw shell waiting commands are not supported.

Observation alone grants neither completion nor claim authority. Completion
requires the selected landing's bound evidence. Restored claims name the exact
result causing restoration; delivery compensation cannot reopen a replacement
claim. The optional production gate additionally requires its explicitly enabled
isolated executor and broker, never an implicit local-shell fallback.
