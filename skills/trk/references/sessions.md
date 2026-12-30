# Launching sessions and workers

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

Rex profiles support only native `omp`, `claude`, `codex` and `pi`
invocations through their matching compiled harness adapters.
Compiled model, reasoning, environment, instruction files and briefing arguments
are preserved. Arbitrary commands and shell wrappers are refused.
Later send, wake and human resume deliver marked text as an explicit paste plus
Enter to the pinned endpoint and block. Success means launcher delivery only, not
harness conversation identity, acknowledgement or completion. tmux, hc and Herdr
remain selectable for new runs, not only historical sessions.
Historical pi-host runs and inbox records remain readable, but the removed
runtime cannot launch, restore or accept input. Their recorded delivery path is
never redirected to terminal input.
Rex adds no inbox acknowledgement/completion or harness-conversation restore
parity. History and retained inbox inspection remain available offline.

## Agent sessions

Start with the exact ID and `trk run ID --dry-run --full --json`. Without an
ID, selection spans the installation, even inside Git; a batch may launch in
several checkouts and in independent scratch. Each selected checkout's primary
configuration is trusted automatically, including ignored executable settings.
Check scope and authority before starting sessions or admitting worker jobs.
The worker and saved-view examples assume a configured `backend` worker
and `@backend` view; use names from the intended scope.

```bash
trk run --json                            # start the first ready issue globally
trk run --query 'repo=none' --dry-run --json # preview the first independent issue
trk run --query 'type=bug priority<=P1' --json # start one matching ready issue
trk run --query '@backend' --dry-run --json   # preview a saved view's first ready match
trk run --limit 3 --json                    # start up to three ready sessions once
trk run --query 'type=bug priority in (P0,P1)' --limit 3 --dry-run --json # preview the ordered batch
trk worker tick backend --json             # fill a named worker's free slots once
trk worker tick backend --dry-run --json   # read-only selection and occupied-slot diagnostics
trk worker list --json                    # fleet capacity, selection and independent waiting-queue health
trk worker status backend --json          # owned issues/states, dispatch history and recovery guidance
trk worker destination backend --json     # inspect routing mode and active fixed binding
trk run <ID> --dry-run --json             # compact preview: routing, workspace, warnings
trk run <ID> --dry-run --full --json      # full redacted plan, instructions and briefing
trk run <ID> --json                       # claim and start the agent in its own terminal
trk agent preview std.agents.implementer --issue <ID> --json # rendered instructions and briefing
trk sessions --json                           # active/waiting sessions: terminal/session liveness
trk send <ID> "Wrap up and finish" --json # native Rex/legacy terminal delivery
trk runs <ID> --json                     # attempt history, including delivery.inbox
trk reap --json                          # installation-wide; release eligible confirmed-gone local claims
```

`trk run ID` and `trk agent preview AGENT --issue ID` use the issue's stored
repository or none, not the caller's checkout. The same applies separately to
each issue in a batch. The example assumes `[imports] std = "builtin:standard@1"`.
`trk agent list` shows prospective plans for compatible active types;
`trk agent check` also validates exports. Use `--repo PATH` for list, check
or a sample preview in a repository catalog. Never combine it with `--issue`.
Compute profiles select model/reasoning defaults and harness adapters; agents
select role instructions, tools and integrations.

In the full preview check `issue.repository`, `provenance.manifests`, route,
base, verification and landing. An independent issue has no Git base or branch.
`workspace.kind` is policy; `workspace.cwd`, `workspace.worktree` and
`workspace.configuration` identify the planned directory, optional Git worktree
and optional target manifest. Preview does not run configured commands or
reserve resources. A missing checkout, invalid catalog or incompatible workspace
blocks launch before claiming. Follow the hint; never substitute another checkout.

- Repository changes use a Git worktree, by default
  `TRK_HOME/worktrees/<repo-id>/<ID>`, on `trk/<ID>` for a new branch.
  Verify the recorded path and branch with Git before writing. Do not
  construct a path from the current directory or use the primary checkout.
- Standard research, planning and operations start in the primary checkout or,
  without a repository, fresh scratch at `TRK_HOME/sessions/<run-id>`. There is
  no branch landing. Record research in notes and links; discover eligible
  gates with `trk gates --issue ID --json` before using a [timer](waiting.md).
- For `trk_config`, follow the [scoped configuration rules](configuration.md).
  The launch directory is not a write grant.

Keep the inherited absolute `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID` across
harnesses, tools, shells and directory changes. Do not pin a claim generation.
For [follow-ups](../SKILL.md#create), select the repository independently.

Only ready issues qualify for a new ordinary run. Closing, waiting or releasing
ends the claim. A gate failure can wake the original, start a replacement for
confirmed local absence, or reopen the issue with evidence. Check the actual
[queue disposition](queue.md) before acting. Do not run `trk attach`: it takes
over the terminal interactively, so suggest it to the user instead. The human
can target a specific recorded attempt with `trk attach ID --run RUN_ID`.

The waiting session is the actor of the latest claim ended with reason `waiting`.
Waiting ends the claim, not the terminal; restore it through eligible resume or wake
before continuing assigned work. Related issue maintenance remains available via
the CLI with agent attribution. Native Rex and legacy `send` and `attach`
use the waiting terminal when no active claim exists. Historical pi-host delivery
never falls back to terminal input. `trk send` text cannot authorize chat resume.
`sessions` marks waiting leases as historical and `reap` skips them.

`trk runs ID --json` separates `claim_authority`, `terminal_presence`,
`harness_ready`, recovery advice and `delivery` evidence. Inspect the matching
attempt's `delivery.inbox` for historical messages and `delivery.wake` for
wake delivery. Do not confuse a live terminal or past receipt with authority.

Without an ID, `trk run` selects by priority, then oldest creation time, then ID, matching
`trk ready`. `--query QUERY` narrows ready work with the same filters and `@saved-view`
ordering as `trk ready QUERY`; extra terms after a view narrow it further.
The default is one session; `--limit N` attempts up to N distinct ready sessions once,
with or without `--query`. A saved view's limit is also an upper bound (zero selects
nothing). Fewer matches start fewer sessions. Existing sessions do not count: this
is not a persistent concurrency cap.

Limits must be positive. ID plus `--query` or `--limit` is rejected; `--foreground`
rejects a limit above one, even for previews. Readiness cannot be overridden:
blocked, claimed, waiting and closed issues never qualify. Invalid queries, unknown
views and empty matches fail without launching anything.

The ordered batch is fixed before launch. Revalidation and claims happen independently
per issue, not for the whole batch. A competing claim, changed readiness or launch
failure does not select a replacement or undo successful launches; later selected
issues are still attempted. Inspect per-issue errors and hints: an unconfirmed launch
may retain its own claim to prevent a duplicate.
`--dry-run` previews without persisting claims or writing files; `--print` instead
claims and prepares each issue without starting it.

`trk run` returns compact receipts by default for preview, prepared and launched
runs: issue/run identity, actor, agent/harness, routing, model/reasoning, workspace,
worktree, session directory, terminal, launcher, status, warnings and
`briefing_delivery`. Preview `run_id` is null; statuses are `preview`, `prepared`,
`started` or `exited`. Started receipts retain `briefing_sent`. Delivery is not
harness acknowledgement or completion. Receipts include the repository (or null)
and manifests but omit prompt text, detailed provenance, execution details and
`plan`.
Use `--full` for the full redacted output: previews and `--print` return
the plan at the top level; started results include `plan`. Persisted plans are
unchanged: inspect `payload.launch_plan` in `trk log ID --json` or
`launches[].plan` in `trk show ID --verbose --json`. `trk runs ID --json` and
`trk show ID --with runs,claims --json` inspect retained attempts and authority.

For limits above one, JSON has ordered `results` with `issue`, `status`
(`preview`, `prepared`, `started`, `failed`), and launch `data` or `error`.
Successful `data` uses the same compact default or explicit `--full` selection.
Any failure returns nonzero using the first failure's exit code and includes every
outcome in `error.results`; pretty output also lists issue IDs and outcomes.
Limit one retains the single-session output.

Named workers are `[workers.NAME]` tables with a `query` and positive integer
`slots`. Installation workers can select globally. For a checkout definition
pass `--repo PATH` on worker commands, including status, tick and destination;
selection is limited to that repository even for an unfiltered query. Equal
names in different scopes do not share worker ownership or launcher destinations.
The optional installation-wide `[capacity] slots` budget still applies across
workers. A reported qualified key `repo:<repository-id>:<name>` can be used
instead of the local name and `--repo`, never together. This is a worker key,
not an issue ID. Preview `trk worker tick NAME --repo PATH --dry-run --json`
in the intended scope. Queries use the same ready filters and saved views as `trk run --query`.
Configuration alone starts nothing; `trk worker tick NAME`
fills free slots once and never enables the waiting queue or a daemon. Empty or
full ticks succeed without starting work.

Rex workers default to the issue's stored primary checkout folder name, or
`trk-independent`. This uses exact labels and never follows the invoking pane.
`trk worker destination NAME --repo PATH --json` inspects policy without
contacting Rex. Only workers with `rex_routing = "fixed"` use a saved session.
Only a human may `--rebind` from a live pane on the configured server.
Rebinding and routing changes affect new launches, not retained attempts.
Never borrow a similarly named profile, worker or destination from another scope.

Humans may opt workers into supervision with `trk worker start NAME...` and disable
new admissions with `trk worker stop NAME...`; both are human-only and idempotent.
Agents must not invoke them or change identity to bypass that boundary.
Human `worker stop --all` spans the installation, including removed definitions;
`--repo PATH` restricts that operation. It does not drain sessions or gates.
`trk worker list --json` and `trk worker status NAME --json` share read-only worker
rows with `trk dashboard --json`: configured/paused/enabled intent, observed health,
query, occupied/total slots, owned issue states (including waiting), current selection,
last real dispatch, failures and next action. Waiting-queue intent and health are
reported separately; dry-run identifies selected IDs or full/no-match/zero-view-limit
without overwriting dispatch history. Removed definitions retain visible ownership.
The local server visits enabled workers round-robin, admitting one each before second admissions.
Queue start never enables workers; worker start never enables waiting checks.
Worker stop preserves active sessions, checks and other workers. Queue stop
preserves enabled workers but stops automatic conditions. Slow conditions do not
block dispatch, and full worker slots do not block checks or closing without
an agent. A wake that needs an agent must regain capacity.
Worker failures back off from 10s to a 5m cap, independently; diagnostics and retry
timing survive restart. An issue explicitly released by its worker agent is
ineligible for automatic admission by any worker for five minutes after release.
It remains ready for deliberate work, and other matches can fill the slot.
Worker status and the Automation console show the deferred issue and retry time.
Once it is safe to continue, use `trk run ID` to start it sooner. Explicit ticks
and their previews do not apply the automatic cooldown.
The local server resumes enabled workers and queue gates
on startup, even from a tracking read or dashboard. Due gates can merge work.
If `status` is `conflict`, ask a human to stop the old
supervisor's workers and queue with the old binary before restarting them with
the new one. Never remove locks.

`trk worker forget NAME --json` removes only a disabled, unconfigured worker's
intent attribution, last failure/retry and last dispatch diagnostics. Agents may
use it; start/stop remain human-only. Retained active/waiting ownership or uncertain
launches refuse cleanup. The cleanup actor is journaled; attempts, runs, issues,
sessions, worktrees, other workers, server and waiting queue are retained.
Missing/repeated cleanup succeeds (`status: absent`); successful removal reports
`status: forgotten`. Reads/restarts do not recreate it. Reconfiguring the name
creates a fresh disabled definition, without restoring removed diagnostics.

Humans can define and start one worker with
`trk worker start NAME --query QUERY --slots N`. Both flags are required together;
the validated definition persists in the installation's `config.toml` or, with
`--repo PATH`, the primary checkout's `.trk/config.toml` for subsequent commands.
Identical starts are idempotent; different definitions under the same name fail
without replacement. This remains human-only; agents must not invoke it.

Reservations, launches (including uncertain ones), resumptions in progress
and active runs use worker and installation slots. Manual launches do not.
Manual and gated waits free both slots after startup is confirmed, but keep
ownership. An early same-session chat resume reuses the launch slot. Delivery
waits for the actual terminal; a replacement needs free capacity. Status separates
`owned` from `occupied`; check `attempts[].occupies_slot` and `resumptions`
(queued issue IDs, including pending replacements). Queued requests use no
slot. `available` and previews account for eligible resumptions before fresh
launches. The local server processes them even after restart or worker pause.
A blocked delivery or a continuation in retry backoff does not reserve a
free slot. Check issue notes for the retry time; do not repeat the request.
If the worker or checkout is unavailable, restore the original policy and
route rather than submitting another wake or switching workers.
Changing the query does not evict owners. Closing, releasing, session exit
or normal started-claim expiry ends ownership.

`--dry-run` reads selection and occupancy without preparing launches, migrating
the database, expiring claims or recovering reservations. A real tick recovers
never-launched reservations only after proving the local preparing process is
gone. Unconfirmed external launches retain their slot and claim across lease
expiry; `trk reap` skips pending launches. Follow the tick's diagnostic: inspect
the launcher before releasing ownership, never retry an uncertain launch blindly.

`trk run` selects the first available launcher in configured `[launcher] use`
order; `--foreground` instead uses the current terminal. The compiled workflow
selects workspace policy. Only actual Git worktrees are recorded as worktrees;
a session directory is not proof of an issue branch or landing authority.
Current Rex, Herdr, hc and tmux backends remain supported. Retained attempts keep
their pinned routing; today's configuration cannot silently reroute them.
Agent preview without `--json` prints the same redacted plan inspection as JSON,
including rendered instructions and briefing; it does not expose a tracker tool catalog.

`trk run --agent NAME` requests an explicit agent override for that run, validated
by the schema-2 compiler. Resources resolve through the explicit catalog and
imported templates remain bundle-local. No directory-discovered type guidance,
legacy harness preference or missing-resource fallback is used.

Inspect compiled instructions and provenance with
`trk agent preview <agent> --issue ID --json` or `trk run ID --dry-run --full --json`.
If compilation fails, report the owning manifest or template and follow the
error hint within your role. Preserve historical content and recorded routing
rather than silently substituting another resource.
