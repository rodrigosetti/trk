# trk reference

## Configuration

The installation (`TRK_HOME`, default `~/.trk`) owns `config.toml`, `trk.db`,
the issue graph, dashboard and queue. Check `trk whoami --compact --json` for `home`,
`db` and `actor`. No checkout is inferred, even inside Git. No registration
is needed: `--repo PATH` for catalog discovery or filing automatically trusts
the primary checkout's optional `.trk/config.toml`, including ignored files
and executable settings. Linked worktrees use the same primary. Consult
[configuration scope](configuration.md) before selecting unfamiliar code.
Only explicit schema-2 configuration is supported. Resources resolve through the
compiled catalog; imports alone activate nothing. Unsupported versions refuse without writes.
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html).

IDs are exact, case-sensitive strings. New IDs have at least five random lowercase
base32 characters; repository IDs also have a project slug and hyphen.
Preserve `api-04kq7` or `04kq7` exactly. Use `#ID` only in prose and `trk/ID`
only as a branch name. There is no suffix, abbreviated or `path:ID` lookup.
See [tracking](tracking.md#repository-selection-and-relocation) for repository
identity, relocation and the distinction between an issue edit and a move.

## Query language

`trk list QUERY` and `trk ready QUERY` take one string of terms joined by AND.

```
name=value  name!=value  name<value  name<=value  name>value  name>=value
name~value             text search for `text`; glob or substring otherwise
name in (a,b,c)
NOT term  or  !term
ready  blocked  due  stale-lease     flags
```

Values: words, `"quoted strings"`, `me` (the acting actor), relative times such as `-7d`, `-12h` and `+30m`, dates (`2026-11-01`), and globs with `*` (`claimed-by=agent:*`).

`list` and `ready` query the same installation from every checkout. `repo=none`
selects independent work; `repo!=none` selects all associated issues. Those
are the only `repo` predicates. For one checkout use `--repo PATH`, not
`repo=NAME`. This restricts matches, not the graph or the catalog for saved
views. Blockers from outside the filtered view still count.

`ready` matches open issues whose incoming blocker mode is satisfied; `blocked`
matches nonclosed issues whose mode is not satisfied. `all` (default) requires
every blocker to finish as done, while `any` requires one. Only state `closed`
with close reason `done` counts; abandoned and waiting blockers never do. No
blockers satisfies either mode. Reopening a done blocker recomputes readiness;
satisfying `any` never closes or abandons sibling blockers.

```bash
trk list --json
trk list --repo . --fields id,repository,title --json
trk ready 'repo=none' --json
trk list 'repo!=none blocked' --json
trk list 'state!=closed' --json
trk list 'state=waiting' --sort next-run --json
trk list 'state in (open,claimed) priority in (P0,P1)' --json
trk list 'claimed-by=me' --json
trk list 'epic=auth-rework' --json
trk ready 'epic=""' --json                         # no epic assigned
trk list 'blocks=m16jg state!=closed' --json       # its nonclosed blockers
trk list 'closed>-7d reason=done' --json
trk list 'text~"feature flag"' --json
```

Options: `--fields id,state,title` picks the JSON keys, `--sort -updated` sorts (a leading `-` is descending), `--limit N`, and `--format jsonl` prints one object per line. `@name` runs a saved view from the tracker's `config.toml` (`@mine`, `@agents`, `@open`, `@waiting`).

Sort keys: `id`, `state`, `title`, `priority`, `type`, `epic`, `created`, `updated`, `closed`, `claimed-by`, `lease`, `next-run`. Issues without an epic sort last with either `--sort epic` or `--sort -epic`. Without `--sort` or a saved view's sort, both `trk list` and `trk ready` order by priority, then creation time, then ID.

The `epic` filter accepts curated names, including archived epics, and ordinary text matching (`epic=auth-*`, `epic in (auth-rework,billing)`). Use `epic=""` for no epic and `epic!=""` for any assigned epic. List/ready issue JSON includes `epic` as a name or null.

## Dependency images

Install Graphviz (`brew install graphviz` or `apt install graphviz`), then run
`trk graph ID -o release.svg`. Embed with `<img src="release.svg" alt="Dependencies">`.
The command invokes `dot` internally; no DOT file, pipeline or viewer is needed.

Choose either one exact issue ID or `--query 'epic=release'` (list syntax,
including `@saved-view` defaults). An ID includes direct prerequisites by default
(depth 1); a query includes every match, isolated nodes and all edges among matches
(depth 0). `--depth N` expands up to N hops; 0 keeps seeds only. `--dependents`
follows downstream without reversing prerequisite → dependent arrows.

Cards separate lifecycle state from readiness and show ALL/ANY done counts.
Only done, not abandoned, counts. Solid links currently block work; dashed
links do not, including waiting alternatives to a satisfied ANY join. Cropping
reports prerequisites outside the view without recomputing readiness or counts.
Shared issues appear once. Without `-o`, stdout is raw SVG regardless of JSON
settings; errors go to stderr. Output files are replaced only after successful
rendering; missing `dot` gives an install hint without clobbering an image.

## The issue object

`trk show <ID> --json` returns the issue in `data` (`schema_version: 14`).
Multiple IDs return an array. Read `id` as a string, not a number or path.
With `--mentions`, `mentions.description`, `mentions.answers` and
`mentions.notes` identify references in the returned text. `start` and `end`
are half-open UTF-8 byte offsets. Follow only `resolved: true` destinations;
historical path spellings are import ledger keys, not filesystem lookups.

| Key | Content |
| --- | --- |
| `id`, `title`, `description`, `priority`, `type` | the authored issue; `id` is an exact string, preserving leading zeroes |
| `repository` | null for independent work; otherwise `id`, `primary_root`, `git_common_dir`, `git_identity`, nullable `label` and `unavailable_since` |
| `content` | saved field order and `answers` for named content, or historical description content; `--verbose` retains origin details |
| `difficulty`, `tags` | optional estimate (null when absent) and assigned tag names |
| `epic` | optional curated epic name, or null |
| `blocker_mode` | incoming blocker policy: `"all"` (default) or `"any"` |
| `state`, `close_reason` | where it is |
| `claim` | null or the active claim: `actor`, `claimed_at`, `lease_until`, `worktree`, `host`, `agent`, `terminal`; managed claims include `run_id` and `authority_generation` |
| `waiting` | Accepted snapshot with `kind` (`manual` or `gated`), wait identity, revision, pending work and original claim. Only gated waits contain gate inputs, schedule, continuation policy and optional exact result. |
| `wake_count` | top-level automatic failed-condition wake count; included only when nonzero and the issue is claimed or waiting; human resume and successful pass wake preserve it |
| `deps` | `blocked_by` and `blocks`, each a list of `{id, repository, title, state, close_reason, priority, epic}`; repository and epic are the other issue's or null |
| `derived` | `ready`, `blocked_by` (unsatisfied blocker IDs when the mode is not satisfied, otherwise empty), `due`, `progress` (`{total, closed}`; closed counts only done blockers), `unblocks_higher_priority` |
| `notes`, `events`, `claims`, `runs` | `--with` selects sections; default `deps,notes`. Either `claims` or `runs` includes both histories. Use `--with notes,runs,claims` to keep notes with authority checks. |
| `gate_result` | latest retained gate observation when present; check a restored claim's own `cause` and `result` for the action that restored it |

Pretty `trk show` explains whether one or every blocker must finish as done, even with no blockers, and marks abandoned edges as not satisfied. It displays the same nonzero wake count as a `wakes` line while claimed or waiting.

`trk dashboard --json` includes `blocker_mode` on every issue, `close_reason` on every edge, and `epic` (name or null) on every issue and both `blocked_by` and `blocks` edges. Edges carry the other issue's epic. Core keeps the dashboard ordered by group, priority, then age; UIs choose their own epic buckets.
Issue rows and edges carry the same nullable `repository`. `dashboard --repo PATH --json` filters issues, not dependencies, readiness or execution. `repositories` is the global inventory and `repository_filter` is the primary root or null. Repeat the selector on `--wait-change ETAG`.

## Commands

Selected commands are listed below. Use `trk --help` for the complete command
inventory and `trk <command> --help` for its options and subcommands.

| Command | Purpose |
| --- | --- |
| `trk list [--repo PATH] [QUERY]`, `trk ready [--repo PATH] [QUERY]` | Global by default; use `repo=none` for unassociated work |
| `trk show <ID>... [--with notes,events,deps,claims,runs] [--verbose] [--mentions]` | Full issues by exact ID; `--mentions` adds read-only `#ID` and imported `path:ID` metadata. Follow only resolved IDs. |
| `trk repo list`, `trk repo move OLD_PATH NEW_PATH` | Inventory recorded checkouts or update the path of the same relocated checkout; not registration or reassignment. |
| `trk fields [--repo PATH] [--type TYPE] [--verbose]` | Ordered required fields and `repository` policy for the selected type, not an issue's checkout object. |
| `trk graph ID`, `trk graph --query QUERY` | [Dependency images](#dependency-images); raw SVG or `-o FILE`, not JSON. |
| `trk import lookup OLD_ID [--source TOKEN]` | Translate an old ID using the selected installation's import ledger, never a source database. |
| `trk import plan SOURCE... --output NEW_DIR` | Offline migration review; `inspection_only` blocks cutover. Follow the [operator handoff](installation.md#project-cutover-is-human-operated), never switch live installations from a session. |
| `trk create [TITLE] [--repo PATH] [--field NAME=TEXT] [-p P0..P3] [--type T] [--epic NAME] [--blocked-by ID]... [--blocks ID]... [--blocker-mode all or any] [--dry-run]` | File without a repository unless selected; discover answers with `trk fields` in the same context. |
| `trk edit <ID> [--repo PATH or --clear-repo] [-t TITLE] [-d TEXT] [--field NAME=TEXT] [-p P0..P3] [--type T] [--epic NAME or --clear-epic] [--blocker-mode all or any] [--dry-run]` | Preserve the association unless explicitly changed. Type or field changes require complete destination answers. |
| `trk epic create <name> [-d TEXT]` | Explicitly create a curated epic; only on user request |
| `trk epic edit <name> -d TEXT` | Replace an existing epic description without changing its name or members; also accepts `--description`, `@file` and `@-` |
| `trk epic list [--all] [--repo PATH] [QUERY]` | Installation-wide epics, active unless `--all`; filters restrict member counts |
| `trk epic rename <old> <new>` | Rename and cascade existing issue references |
| `trk epic archive <name>` | Reject assignments and hide by default; retain existing members |
| `trk claim <ID> [--lease 30m] [--worktree PATH] [--force]` | Ready open → claimed. A worktree records a location, not a repository reassignment. |
| `trk release <ID> [-m NOTE] [--force]` | claimed → open |
| `trk renew <ID> [--lease 30m]` | Extend a lease |
| `trk close <ID> [--abandoned] [-m NOTE] [--force] [--dry-run]` | Close from open, claimed or waiting |
| `trk observe TARGET --timeout DURATION [--observer ID]` | [Bounded read-only observation](waiting.md#blocking-observation) of another issue closing as done; no durable edge, wait or claim renewal. |
| `trk gates --issue ID` | Discover eligible gates and typed inputs for this issue without executing handlers. |
| `trk wait <ID> --reason REASON [--gate NAME --param NAME=JSON --on-pass close or wake --every 5m] [--dry-run]` | Accept a manual or named-gate wait; gate-only options are forbidden on manual waits, and validated against the gate contract otherwise. Manual waits alone permit `--force`. |
| `trk reopen <ID> [-m NOTE]` | waiting or closed → open |
| `trk resume <ID> --chat-reply --message MESSAGE` | Original waiting agent reports a direct human reply for either wait kind, unless opted out |
| `trk resume <ID> --message MESSAGE [--start-if-gone] [--allow-pass-wake]` | Human-only: resume the original live waiting session, opt in to replacement on confirmed local absence or grant the original a further pass wake |
| `trk queue [list]` | List waiting issues and their conditions (the default subcommand) |
| `trk queue schedule [--json]` | Read-only runner and condition schedule, including future and stalled conditions |
| `trk queue locks [--json]` | Inspect global and pool slots, held keys, blocking issue IDs and recovery fences |
| `trk queue start [--pause DURATION] [--no-gc]` | Human-only: enable automatic checks on the local server or adopt a watcher; pause defaults to `30s` |
| `trk queue stop [--force]` | Human-only: disable automatic checks and drain active gates, or explicitly interrupt verified local checks with `--force`; report unconfirmed remote shutdown |
| `trk queue status [--json]` | Read-only intent, observed status, runner and diagnostics; available to all actors |
| `trk queue log [-f or --follow] [-n N or --lines N]` | Show the last 20 log lines by default, optionally following output |
| `trk queue unlock` | Human-only audited stale-lock recovery; runs no conditions or GC |
| `trk queue run [ID] [--all] [--watch [PAUSE]] [--dry-run] [--no-gc]` | Run compatible gates concurrently across the installation, then optionally clean up closed-as-done resources. Watch is human-only. |
| `trk note <ID> [TEXT or -] [--amends SEQ]` | Append a note |
| `trk dep add <ID> --blocks <ID>`, `trk dep remove <ID> --blocks <ID>` | Add/remove blocker edges; use `--blocked-by` for the mirrored direction |
| `trk link <ID> <URL> [-l LABEL]`, `trk unlink <ID> <URL>` | Attach or remove an http(s) address the dashboard opens (a pull request, a preview) |
| `trk log [ID]` | Issue timeline, or all tracker events including epic changes without an ID |
| `trk run [ID] [--agent A] [--harness H] [--model M]` | Claim and start a ready issue in its stored context. Without ID, first ready issue globally; overrides apply only to this launch. |
| `trk run [--query QUERY] [--limit N]` | Select ready work across the installation. Inspect [batch outcomes](sessions.md) individually. |
| `trk run [ID] --dry-run` | Read-only compact preview receipt; does not retain a claim, write files, or start the agent |
| `trk run [ID] --print` | Claim, write launch files, and return a compact prepared receipt without starting the agent; not read-only |
| `trk run [ID] --full` | Preserve the previous full redacted output, including with `--dry-run`, `--print` and batches |
| `trk worker tick NAME [--repo PATH] [--dry-run]` | Fill free slots after eligible resumptions; preview is read-only. Uncertain launches use capacity; waits and queued requests do not |
| `trk worker start NAME...`, `trk worker stop NAME...` | Human-only admission controls; add `--repo PATH` for checkout workers. `stop --all` without a selector stops admissions across the installation, not sessions or waiting checks. |
| `trk worker list [--repo PATH]`, `trk worker status NAME [--repo PATH]` | Read-only fleet/drill-down: intent, health, query, capacity, ownership, selection, dispatch history and recovery guidance alongside independent waiting-queue health; dashboard JSON shares worker rows |
| `trk worker destination NAME [--repo PATH]` | Inspect Rex routing and any active fixed binding. Only humans may add `--rebind`, and only for a worker with `rex_routing = "fixed"`. |
| `trk worker forget NAME [--repo PATH]` | Forget only disabled, unconfigured, unowned worker intent/failure/dispatch diagnostics; actor-audited and idempotent; retains run/issue history, sessions, resources and unrelated services |
| `trk runs ID`, `trk sessions`, `trk send <ID> TEXT`, `trk reap` | Inspect all retained attempts for one issue, list active/waiting sessions, steer a recorded terminal, or release eligible confirmed-gone local claims across the installation |
| `trk gc [ID...] [--dry-run] [--abandoned] [--older-than DURATION]` | Collect closed issues' local sessions, worktrees and safely deletable managed issue branches |
| `trk agent list [--repo PATH]`, `trk agent preview <agent> [--issue ID or --repo PATH]`, `trk agent check [--repo PATH]` | Inspect the selected catalog; an issue preview uses the stored association and includes rendered instructions and briefing |
| `trk install`, `trk install --list-bundles` | Initialize a user tracker and shared skill. Choose one of `--guided`, `--bundle local` (default), `--bundle github`, `--from FILE.toml` or `--minimal`. Directory imports are unsupported. |
| `trk whoami [--compact] [--repo PATH]` | Identity (`home`, `db`, `actor`, `version`, `skill`, nullable selected `repository`); omit `--compact` for catalog and queue diagnostics |
| `trk backup <PATH>` | Consistent database-only backup to a new file |
| `trk upgrade --json` | Preview a compatible per-user upgrade. Not a substitute for offline import. See [installation](installation.md). |

`-d` takes text, `@file`, or `@-` for stdin. Named field values are literal.
There is no raw shell wait option. Use a named gate or a manual wait.

`trk close` defaults to `done`; `--abandoned` selects `abandoned`. Issue JSON retains `close_reason`.

`trk claim --force` creates a fresh claim even for the current claimant, resetting
`wake_count`; claiming one's own active claim without force is idempotent and
preserves it. Only humans can override another claimant with `release --force`,
`close --force`, or `wait --force`. `claim --force` permits humans and agents to
replace the claimant, subject to launched-session identity protections.

Managed supervisors renew automatically and, after confirmed lease expiry, attempt
recovery on the next renewal tick. No agent recovery command, token or human approval
is required. Recovery retains the assigned run, actor, routing and wake count with
a fresh lease and generation, and starts nothing. The issue must be open and ready,
its latest claim must have expired for that run, and there must be no current owner,
revocation or replacement. Worker-owned runs require original worker capacity.

The original supervisor must match its immutable launch-time host, PID and kernel
birth identity; caller-supplied actor/run/path/terminal labels are not proof.
Unsupported inspection and old sessions without process evidence fail closed.
Preserve inherited `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID`. Normal managed
authority follows the current generation; do not pin one.
Transient database errors are reported and retried, not treated as proven loss;
proven replacement or revocation is surfaced. Waiting/resume/wake are ordinary
session transitions and keep their existing rules. Ordinary `claim` and `renew`
are unchanged; never reclaim a launched identity through `claim` or `--force`.
`--dry-run` establishes no evidence; `--print` prepares a run, with evidence recorded
when its supervised session starts.

A satisfied prerequisite or supported `--on-pass wake` gate restores the eligible
original claim for pending work. This is one-shot per original session across
gates, independent of the failure-wake cap. Only explicit human
`resume --allow-pass-wake` grants one additional follow-up; ordinary resume does
not replenish it. Unavailable restoration, failed delivery or restored-lease
expiry reopens pending work. Compensation can end only the exact restored claim,
never a replacement claim. Delivery is not acknowledgement or completion.

Queue JSON distinguishes `passed` (closed), `pass_woken` (original continued),
`pass_replaced` (replacement continued), `pass_reopened` (continuation unavailable),
`woken` (original woken for repair), `replaced` (replacement started for repair),
`replacement_failed` (admitted start not confirmed), `failed` (repair reopened),
`deferred` (waiting for worker capacity), `retry` and `skipped`. Only gated waits include `on_pass`.

Creation and type edits select active catalog types and require their named nonblank answers via `--field NAME=TEXT`. Discover required names with `trk fields --type TYPE --json`. For repository work, pass the same `--repo PATH` to fields and create, even for a managed follow-up. Historical content remains readable after a type disappears; no directory discovery or silent type fallback is used.

```sh
trk create "Add claim leases" --repo . --type change --json \
  --field scope="Expire crashed agents' claims before writes." \
  --field acceptance_criteria="Expired claims become available; live leases remain claimed."
trk create "Fix login timeout" --repo . --type bug --json \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out."
```

Epics are optional curated themes, never created implicitly by assignment. Names start with
a lowercase letter, then use lowercase letters, digits and hyphens. Unknown or archived epic
assignments return `invalid_field` with active names in `error.allowed` and a hint to pick
one or omit the epic if none fits. An issue has at most one epic. Archiving keeps existing
members; unrelated edits preserve that membership. In the interactive editor, `epic = ""`
or removing the `epic` key clears it. Epic command JSON uses the standard envelope:
mutations return one epic object and `list` an array, with `name`, `description`,
`created_by`, `created_at`, `archived_at` and `issue_count` (all matching states,
including closed unless filtered out).
`trk show` displays membership; `trk log` without an ID includes `epic_create`,
`epic_rename` and `epic_archive` with null `issue_id`. Membership changes, including
initial assignment, are per-issue `set` events.

Choose an existing active epic by its description only when it genuinely fits;
otherwise omit `--epic`. Creating epics is rare:
use `trk epic create` only on the user's explicit request, never automatically while
filing work. `trk show` includes current membership. Briefings show membership and an active
epic menu; template context exposes `issue.epic` and the active `epics` array.

New normal installs write user settings with `schema = 2`,
`use = "std.compositions.local"` (or `.github`) and an `[imports]` entry
`std = "builtin:standard@1"`. No standard agents, types, prompts or harness
adapters are copied. Grammar version 2 and bundle API version 1 are independent.
Imports expose names; `use` activates a composition.
Both compositions activate eleven types: `change`, `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven require a repository and use `implementer` /
`repository_change`. The other four permit either context: research and plan
use `researcher` / `planner` with notes delivery; ops uses `operator` /
`service_operation`; `trk_config` targets the user or repository manifest.
The default is `research`
without a repository and `change` with one. Only repository changes receive
landing recipes. Public review/reviewer exports are not automatically activated.
Local landing verifies the combined result before merging; empty `[run] verify`
skips verification, not merging. GitHub requires authenticated `gh` and waits for
PR merge without granting authority to merge.

Use `--bundle local|github` and `--list-bundles`; removed preset flags have no
aliases. `--from FILE.toml` imports the manifest's canonical absolute path as
`custom` and selects `custom.compositions.local`. Custom dependencies
must be explicit. Directory imports are unsupported. Neither custom-only nor
`--minimal` implicitly activates standard. Minimal writes only schema and identity.

Finish sessions and back up the tracker home before upgrades. Unsupported or unversioned
configuration refuses without writes. `install --force` is rejected. Preserve
historical content and pinned session routing; compile and preview explicitly
selected schema-2 resources before new launches.

The blocker-mode migration gives existing issues `all`. Only blockers closed as
done now count, so previously satisfied abandoned blockers may make open issues
no longer ready. Review their relationships rather than treating abandonment as
completion.

`trk attach <ID>` interactively takes over the same terminal as `send`; suggest it to the user rather than running it. Active claims take precedence even without a terminal. With no active claim, `send` and `attach` use the latest claim only if it ended with reason `waiting` and the issue is in the waiting state. That session may add notes and report follow-ups; lifecycle changes require a restored claim. For either wait kind, unless opted out, it can report a direct unmarked human reply through `trk resume <ID> --chat-reply --message "verbatim human reply"` to restore its claim. Closing, reopening or replacement ends eligibility to restore that historical waiting claim; it does not create an issue-scoped CLI permission boundary.

Without a repository there is no base. For repository work, when `[run] base` is unset, detection uses `origin/HEAD`,
then the current branch of the primary checkout, then `main`. An explicit
value wins. New issue branches use `trk/<ID>`
and start at that base; existing issue branches are reused. Landing gates bind the trusted base and issue
revision at acceptance; prompt templates can use `{{ base }}`.

Fresh built-in installs detect Herdr, `hc` and tmux, plus harness commands
(`omp`, `claude`, `codex`, `opencode`, `pi`) in order. A qualified running local
Rex is preferred for a native default harness (not OpenCode). Schema 2 persists
`[launcher] use` and profiles, plus an explicit `[compute] default` for the first
detected harness: `std.compute.normal`, `std.compute.normal_claude`,
`std.compute.normal_codex` or `std.compute.normal_pi`; OpenCode uses a local
profile without reasoning. No detection leaves
the composition default and warns to edit `[compute] default`. No legacy harness
preference fallback is used.
If no launcher works, install one, edit `[launcher] use`, or run foreground.

`trk run` selects the first available launcher in configured `[launcher] use`
order; `--foreground` uses the current terminal. The compiled workflow selects
workspace policy using the issue's stored repository or none. An actual issue
Git worktree is distinct from a session directory or primary-checkout cwd.
Preview with `trk run ID --dry-run --full --json`; see [sessions](sessions.md)
for workspace paths and [recovery](recovery.md) for retained runs.

Default run receipts retain identity, repository, manifests, routing, workspace,
warnings and briefing delivery, without prompt text, full provenance, execution details or `plan`.
`--full` returns the plan at the top level for previews/preparation and under
`plan` for started runs. Delivery does not imply harness acknowledgement or
completion. Retained snapshots are unchanged: inspect `payload.launch_plan` with
`trk log ID --json` or `launches[].plan` with `trk show ID --verbose --json`;
`trk runs ID --json` and `show ID --with runs,claims` expose run/claim history.

Discover standard or custom gates in the issue's catalog with `trk gates --issue ID --json`.
Their typed parameters cannot override trusted context or execution metadata.
Custom executable handlers use the same pinned `gate-v1` protocol; imported
resources must be activated by the selected workflow to become eligible.
Manual waits have no executing handler, schedule or result: `--all` excludes them,
and an explicit queue ID cannot execute them. `--every` is allowed only by repeating gates.

Trusted handlers receive the accepted workspace and applicable repository,
worktree, branch and base through JSON `context`, never from the runner's cwd.
Ordinary handlers inherit the runner environment with `TRK_HOME` pinned and
managed actor/run/authority and Git context stripped. They are not sandboxed.
Isolated script transports and result handlers instead receive only
a fixed system PATH; operator credentials must remain outside the guest.

Explicit queue IDs and `--all` allow early timer observations, which remain pending
at the accepted deadline. They cannot bypass isolated production-script retry
schedules. Interrupted isolated attempts query the same attempt's durable receipt
without resubmitting code; completed evidence is reused for delivery, not replayed.

`local-merged` binds the actual worktree and accepted revision, verifies the
combined tree using trusted `[run] verify`, then guards publication and records
a receipt. Empty verification skips only verification. `pr-merged` observes the
bound PR without granting merge authority. Do not substitute shell recipes.
Observations, wait/result identity, completion receipts and claim-bound delivery
are distinct. Read-only views never rerun providers to reconstruct evidence.

One queue admits independent gates concurrently; each wait retains its own
accepted execution context. Human-only `trk queue start` activates the local
server's queue, starting the server if needed. It normally returns after
watcher registration, but can succeed with only a live supervisor during startup
or retry; success does not guarantee a ready runner or completed conditions.
It adopts an existing live local supervisor or watcher, and serializes concurrent
start/stop operations with the tracker home's `queue-control.lock` held until the operation
returns, including supervisor-only startup. Scheduled progress appends to
`queue.log`; no terminal must remain open. Start and stop reject agent actors.
Adoption retains the watcher's existing pause, cleanup options and output destination;
foreground output is not retroactively redirected and manual adoption adds no supervisor.

`trk queue status --json` returns `enabled`, `set_by`, `set_at`, `status`, nullable
`runner` and `supervisor`, `log_path` and durable nullable `last_failure`. Intent is
persisted separately from liveness: `running` means enabled with an idle runner,
`working` means a live runner owns the condition pass (even when disabled),
`restarting` enabled with a live supervisor but no runner, `stopped` disabled without
a runner, `down` enabled without a runner or supervisor, and `unmanaged` disabled
with an idle runner. Dashboards expose the same queue state.
`runner` uses the existing nested identity/timing snapshot. Live `supervisor`
contains `pid`, `host`, `started_at`, `heartbeat_at`. `last_failure` contains
`at`, `message`, nullable `exit`/`signal`, `consecutive_failures`, and nullable
`next_retry_at`; it survives replacement, stop and disable, with the retry
timestamp cleared when cancelled or launched.
Start JSON also reports nullable top-level runner `pid`, nullable `supervisor_pid`,
`host`, `log_path`, `adopted` and `enabled`. `pid: null` with a non-null
`supervisor_pid` means supervisor-only startup or retry, not a failed start.
A non-null `pid` reports an observed live runner, not completed conditions.
Re-read `queue status --json` for a non-null `runner` to distinguish runner
readiness from supervisor-only `restarting`; `last_failure.next_retry_at`
identifies a pending retry. Due conditions remain stalled with no ETA until a
runner is live. Stop reports `enabled: false`, `stopped`, remote runners and the outcome.

Stop interrupts the server's queue watch and signals only verified local foreground watchers, never remote PIDs.
It cancels pending retries without stopping worker scheduling in the local server.
Managed remote watchers observe disabled intent at a
safe boundary. A manual watcher started while disabled remains unmanaged until
it observes enabled intent, then exits at a disabled boundary (including idle polling).
One-shot runs are independent of enablement. Unexpected queue loop failures
retry after 10s, doubling to a 5m cap; 5m stable running resets the streak.
Disabling queue intent lets active work reach a safe boundary without restarting
the watcher; stop interrupts local work. Neither counts as a failure. After
server loss the next local startup resumes enabled workers and checks with
the saved operator and options. Even tracking reads or dashboards can trigger
automatic merges. `trk server status` inspects without starting the server.
For server-managed checks both PIDs identify the same local server.

`queue log` reads the tracker home's `queue.log`; `--follow` is long-running. Logs exceeding
1 MiB are truncated in place at start, watch-pass boundaries, idle polls and
heartbeats, preserving the inode; bursts may briefly exceed that threshold. Logs and
control files are local runtime state.

`trk queue schedule` inspects the shared dashboard schedule without executing
conditions or cleanup or acquiring the queue lock. Human waits are excluded.
Pretty output shows runner PID/host, busy/idle state, next pass and pause, then
Running with individual elapsed times, Queued without serial positions or
start predictions, Scheduled with future `next_run_at`, and Stalled for due conditions
without a live runner. Scheduled entries sort by next-run time then ID; stalled
entries retain queue priority order. No runner means no running/queued conditions
or ETAs, but future conditions remain scheduled.

`trk queue schedule --json` uses the normal envelope with
`data: {at, runner, scheduler, running, queued, scheduled, stalled}`: `at` is an RFC 3339
snapshot timestamp, `runner` is the dashboard runner object or null, and all
four groups, including `running`, are arrays.
Gate rows carry `issue`, `repository_id`, `wait_id`, gate name, timing and
`admission` rather than the full accepted handler or result. Manual waits are
excluded. `queue locks` and `queue status` share `data.scheduler`; inspect
`checks[].admission.blockers` for the reason, key and `holders` (issue IDs).
`admission.order` is scan order, not an ETA or promise to start first.
Plain `trk queue run --dry-run` instead previews only due conditions
and eligible cleanup, not the full future schedule.

`trk queue run --json` dispositions describe lifecycle and delivery, separately
from the exact gate result's observation or runner-error evidence:

| Result | Outcome |
| --- | --- |
| `passed` | Satisfied gate with valid completion evidence closed the issue as done. |
| `deferred` | Repair or follow-up awaits worker capacity; no restored authority. Do not repeat the gate. |
| `pass_woken` | Satisfied gate restored the original claim and fresh lease and delivered continuation. Issue remains claimed for pending work, not closed. |
| `pass_replaced` | Satisfied gate started a tracked replacement for pending work. |
| `pass_reopened` | Satisfied gate could not restore or deliver continuation; issue reopened with evidence and pending work. |
| `retry` | Pending observation leaves the issue waiting for its next scheduled check. |
| `woken` | Needs-attention observation or runner error restored the original claim and delivered repair work. |
| `replaced` | Attention or runner error started a tracked replacement for repair. |
| `replacement_failed` | Replacement admission consumed the result, but launch did not confirm a start. |
| `failed` | Needs-attention observation or runner error reopened work (no eligible live session, wake cap reached or failed delivery). |
| `skipped` | Issue changed during the condition or wake delivery. |

Repair results include a bounded observation summary or runner-error
diagnostic in `output`, not combined stdout/stderr. Compatibility `exit` values
are pending `75`, needs attention `1`, satisfied `0`, runner error `null`; they
are not process exits or substitutes for structured evidence. An actual nonzero
handler exit, including 75, is a runner error; only a valid `pending` observation
schedules a retry. The dashboard journal likewise records bounded summaries or
diagnostics; historical entries remain unchanged. Its `woken` disposition covers
both satisfied continuation and attention/error repair wakes, not a process outcome.
The queue prefers a confirmed-live local original with a pinned send route.
`[queue] start_if_gone = true` (also when omitted) permits a replacement only for
a confirmed-gone tracked local original. Missing routes, uncertain liveness and
send errors do not qualify. Set `false` to reopen instead.

`[queue] max_wakes` caps failure wakes (default `5`; `0` disables them, not the
separate successful continuation). The cap and `wake_count` increment are
atomic with restoration or automatic replacement admission, before delivery or
launch. Waiting, human resume and automatic replacement preserve the count.
An explicit fresh claim resets it; an idempotent claim does not.

After each non-ID pass, including a pass with no due conditions, `trk queue run` cleans up all eligible
closed-as-done issues, including manual closes; abandoned issues are excluded. `[queue] gc`
defaults to `true` and `[queue] gc_grace` to `"1h"`, also when omitted. The grace is a minimum
duration since closure, not a cleanup deadline; unsafe resources may remain for later passes.
`--no-gc` disables cleanup for the entire invocation, including watch; explicit-ID conditions
never clean up resources. Automatic cleanup uses the same queue lock, short database
transactions, per-issue reservations and safety rules as manual GC, after conditions and
before releasing the lock. Git and launcher commands run outside database transactions.
`--dry-run` previews conditions and cleanup without executing conditions, removing resources,
reserving targets, recording completion or writing cleanup notes.

Cleanup errors are advisory: they do not undo condition outcomes or alter the command's exit
status. Optional condition `data.gc` is `{dry_run: bool, issues: [...]}` with the same
issue/resource objects as manual GC below and optional `errors: [string, ...]`; omit `gc`
when there are no eligible issues and no errors. Pretty output adds one concise line per
issue with removals (planned removals in dry runs); skips and their reasons appear once
per issue per run, avoiding repeated watch noise.

### Human-authorized resume

Only a human may authorize CLI `trk resume <ID> --message "Continue with this decision" --json`. It works for waits with or without a condition. The `--message` value is required; an empty or whitespace-only message returns `bad_args`. An agent actor receives `not_permitted` and must ask a human to authorize that CLI path, never impersonate a human. The separate CLI chat-report path below does not record human authorization.

By default, human resume requires the original session to be confirmed live on
its recorded local host through its pinned launcher, with delivery configured.
It restores the latest waiting claim's actor and session with a fresh lease
before sending the message. Original-session restoration preserves `wake_count`
and does not require remaining `[queue] max_wakes`. `--allow-pass-wake` grants an
extra pass-wake only to the restored original. `trk send` never restores a claim.

With `--start-if-gone`, a live session still resumes normally. Confirmed local
absence permits a new tracked run under ordinary launch and blocker rules,
preserving issue work and putting the instructions in its initial briefing.
Unknown or remote liveness, missing configuration, in-flight checks and send
failures never trigger replacement. The human's handoff is recorded in history.

JSON `data.outcome` is `resumed`, `replacement_started` or `queued`. For both
human and chat resume, `queued` means `delivered: false` and no restored claim.
Wait for later delivery; do not repeat the request. On human `resumed`,
`delivered: true` confirms only that the launcher accepted the send.

After a failure, inspect `trk show <ID> --with runs,claims --json` before recovery.
Wait for in-flight checks; do not clear a live queue lock. Failed delivery ends
only the exact restored claim and opens pending work. A failed replacement launch
can leave the issue open or a launch pending; resolve uncertain launches before
trying another start. On an open issue use `trk run`, not resume. See
[waiting](waiting.md#human-authorized-resume) for details.

### Same-session chat resume

For either wait kind, the original waiting agent can run
`trk resume <ID> --chat-reply --message "verbatim human reply"` with a direct,
unmarked human message from that chat. It must be nonblank and is stored verbatim.
The command requires the original waiting actor/run, no active claim and no
conflicting execution. Immediate restoration supersedes the wait with a fresh
claim and lease without terminal probing or launcher delivery. A queued report
instead awaits capacity and later delivery. Neither path satisfies a gate
or resets wake limits. An agent-attributed `resume_chat` event and note record the
reply, not human authorization. Verify the restored claim before working.

The deprecated `[wait] chat_resume = false` still refuses chat resume with the
human CLI resume hint. Notes, tool results, condition output, agent-generated text and marked
`[trk-delivery ...]` terminal deliveries never qualify as human chat replies.

### Garbage collection

`trk gc [ID...] [--legacy-hc] --json` considers all historical claims of closed-as-done issues
in this installation. Optional IDs limit the selection; `--abandoned` also includes abandoned
issues, and `--older-than 7d` limits it to issues closed over a week ago. Open, claimed and
waiting issues are never collected. Only local-host resources are eligible.

GC serializes with the waiting queue. It snapshots candidates in a short DB transaction,
then revalidates each issue before reserving it for removal. Reopened or reclaimed issues
invalidate the snapshot, even if closed again before removal. Reopening a reserved target
is refused with a retry hint. Git and launcher commands run outside DB transactions, so
other issues' writes and claim renewals remain available. Results and notes are recorded
in a second short transaction; reservations are released with queue ownership, including
dead-holder recovery.

Once all recorded resources are removed or proven absent, GC records completion.
Automatic cleanup skips completed issues without probing again; explicit `trk gc ID`
re-inspects them. Skipped resources or failed operations keep the issue retryable.
Reopening clears completion. GC protects live attempts and refuses overlapping claims
or relocation of the reserved repository while removal is in progress.

Sessions use the historical claim's pinned launcher and its optional `close` operation,
never today's selection order. Missing launcher profiles are normally skipped without
blocking independently owned Git cleanup. Herdr matches exact recorded terminals, never
titles. Dedicated worktree spaces can be closed, protecting the caller's current space
and other issues' active or waiting sessions. Shared project-space sessions use recorded
ownership: closing marks only the issue tab, and GC closes only the recorded issue
terminal's pane. The dashboard, project space, other issue tabs and user-created splits
are preserved. Uncertain ownership is skipped, as is the last pane of the last native
tab, whose removal would close the shared space.

GC uses the materialized run's original `sessions/<run-id>/` directory, including
unassociated scratch. A UUID, issue ID or claim cwd alone does not authorize removal.
Changed identities, symlinks, current directories and overlapping live attempts are
skipped. Internal symlinks are removed without following their targets. Session files
are retained while terminal cleanup is skipped. Imported history, archives, settings,
gate executables and operation evidence are not disposable run files.

The run's repository ID, primary checkout and physical Git common directory must still
agree; a missing, moved or replaced checkout is skipped. The caller's repository and
current defaults are irrelevant. GC checks the original linked worktree's path, identity
and branch, never forces Git removal and never prunes stale registrations. After the
worktrees are gone, branch deletion requires matching reflog identity and `git branch -d`.

#### Historical hc recovery

`--legacy-hc` requires explicit issue IDs and independently verified hc provenance for
claims with a NULL or empty launcher profile. Terminal spelling, aliases and today's
default launcher are not evidence. It neither selects a launcher nor overrides named
profiles. Preview with `trk gc ID --legacy-hc --dry-run --json`. All ordinary eligibility,
host and safety gates apply; the current `HC_TERMINAL_ID` and other issues' active/waiting
terminal identities are protected.

Recovery inventories with `hc ls --all --json`, matching only the exact recorded address.
A valid inventory without that address proves absence; failed, unavailable or malformed
inventory does not. For a present address, `hc get ADDRESS --json` must confirm the exact
address, finished state and recorded cwd (or associated primary if none), plus the exact
`TRK_ACTOR=<actor>` argv word; shell strings are split on ASCII whitespace. Only a finished,
identity-matched session is removed with `hc rm ADDRESS --json`. Live, ambiguous,
mismatched or unavailable sessions are skipped; recovery never kills a live session.

Real removal or proven absence appends a structured, caller-attributed GC-only note receipt:
`gc_session: {claim: ID, terminal: ADDRESS, host: HOST, backend: "hc"}`.
It is bound to that historical claim and leaves its original launcher and other data
unchanged. Later ordinary GC and pending-condition cleanup consult the receipt and recheck
hc, avoiding repeated missing-profile warnings for an absent session. A receipt is not
proof of continued absence or a launcher override. Failed or skipped recovery writes no
receipt; dry runs write no notes.

#### Output and dry runs

The standard envelope contains `data: {dry_run: bool, issues: [{id, session, session_dir,
worktree, branch}]}`; optional `errors: [string, ...]` reports collection errors.
Each of the four resource outcomes has `status` (`removed`, `absent`, `skipped`) and
`reason`. Session, session-directory and worktree outcomes include `items` only when
nonempty; there is no guaranteed `items` key. Each item has its own `status` and `reason`.
Managed items identify `run_id` and nullable `repository_id`, plus `terminal`, `path`
or `branch` when known. `space` is optional. For gated history, `gate_artifacts`
reports an informational skip that does not prevent completion of other cleanup.

`trk gc [ID...] --dry-run --json` removes nothing, writes no notes, reserves no targets
and records no completion. Planned removals use `removed` with a `would remove ...`
reason and `dry_run: true`. Real removals append caller-attributed notes; already-absent
resources and skipped outcomes add none, except for the first successful legacy-hc
recovery receipt above. An unchanged second run adds no cleanup note.

## Errors

| Exit | Meaning | Codes |
| --- | --- | --- |
| 1 | Internal or incompatible database | `internal`, `db_corrupt`, `newer_database`, `unsupported_database` |
| 2 | Usage or ambiguous historical reference | `bad_args`, `bad_query`, `ambiguous_reference` (see `candidates`) |
| 3 | Not found | `not_found`, `not_installed` |
| 4 | Validation | `invalid_field` (see `allowed`), `invalid_state` (see `state`), `cycle`, `config_invalid` |
| 5 | Conflict | `claimed_by_other` (see `claimant`), `not_claimant`, `blocked` (see `blocked_by`), `busy`, `not_permitted` |

Every error carries a `message` and usually a `hint`, often the exact command to run next. A condition that fails is not an error of `trk queue run`: it exits 0 and reports the result.
