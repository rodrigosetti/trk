# Changelog

## Unreleased

- Humans can use `trk adopt ID --target REF` or `--branch NAME --base BASE` to continue existing work in a dedicated checkout. Preview with `--dry-run`. Trusted bundles define target resolution, admission checks and delivery inputs. The standard GitHub bundle accepts `--pr URL`, checks PR identity with authenticated `gh` before wait preview or submission, and defaults to the adopted PR. **SQLite 32 is a one-way upgrade from 30 or 31.** Drain and back up before upgrading; rollback requires the previous binary and matching backup.

- The dashboard’s Launch session dialog accepts an optional multiline **Launch message**, appended as written to the initial prompt for that run only.

- `trk wait ID --gate blockers-satisfied --reason TEXT` pauses an active session until its live blockers satisfy `all` or `any`. It follows dependency changes across repositories without polling and requests a wake, never completion. Existing 3.0.0 sessions keep their original gates; start a new session to select the new gate.

- Worker slots now limit concurrent execution, not outstanding sessions. Manual and gated waits free both worker and installation slots. Eligible resumptions take priority over new launches. When full, `resume` (including `--chat-reply`) returns `queued` without restoring authority; gate wakes report `deferred`. The local server picks these up across restarts, even for paused workers. Gate checks and closing without an agent remain independent.

- `trk server stop` now drains active gates, launches and requests instead of interrupting gates. It shows progress without disabling automation or ending sessions. Use `trk server stop --force` if you relied on interrupting server-owned checks; a later read can restart enabled automation.
- Routine GitHub CI runs on Linux only. **Release archives** defaults to validation. Maintainers can choose **publish** on `main` to prepare versioned notes, verify both native archives, tag and publish in one run. Manual `v*` tag releases remain supported.
- Attended source upgrades from SQLite 30 to 31 no longer mistake the installer's own status check for database changes. The installer still refuses to restart if verified files change before restart.
- Native release rehearsals wait for the dashboard to show the new worker slot owner before testing Pause. A normal slot handoff no longer fails the rehearsal with a stale review.
- Issue mutations print a one-line outcome receipt by default. Use `--full`
  for issue details; read commands and JSON output are unchanged.

## 1.0.0

First stable per-user release. There is no intervening 0.2 release. The storage and CLI cutover is incompatible with the `v0.1.0` project tracker. Keep the old binary and data together: import project databases offline, and drain and back up existing per-user homes before upgrading. SQLite 31 is a one-way upgrade from 30; rollback requires the matching old binary and a verified backup, not an in-place downgrade. Follow the [installation and upgrade guide](https://rodrigosetti.github.io/trk/install-upgrade.html) before replacing a binary.

- A direct human reply in the original waiting chat can resume manual, timer, prerequisite and completion waits, including `pr-merged`. This supersedes the wait without satisfying a gate or authorizing landing. `[wait] chat_resume` is deprecated: remove explicit `true`; keep `false` to retain the existing human CLI-only opt-out.
- Initialize once with `trk install` from any directory. `~/.trk` (or `TRK_HOME`) owns the database, settings and runtime files. Shared agent guidance defaults to `~/.agents/skills/trk`. No upward discovery, `TRK_DIR`, `--dir` or checkout registration.
- Issue IDs are exact strings such as `04kq7`; retain leading zeroes. Use `#04kq7` in notes, `04kq7` on the CLI, `trk/04kq7` for a new issue branch. Translate old IDs with `trk import lookup OLD_ID --source TOKEN`, never by stripping a prefix.
- Sessions, launches, automation, cleanup and diagnostics now use the same local API as issue tracking. Native archives include the [OpenAPI contract and generated client](docs/json.md#cli-tracking-client). [Try the candidate without replacing your CLI](docs/install-upgrade.md#try-the-tracking-cli).
- `trk dashboard` opens the embedded web console and starts or reuses the local server in the background. Pair with the one-use code shown only on a terminal. Use `--no-open` for a headless URL. Manage the server with `trk server start`, `status`, `logs` and `stop`, or use `trk server run` in the foreground. See [early use, readiness and rollback](https://rodrigosetti.github.io/trk/install-upgrade.html#try-the-web-dashboard).
- Console 10 lets you combine multiple repositories, epics, issue types, priorities, statuses and tags. See matching counts, include closed work with **All statuses**, and save the filters as a browser view.
- Console 7 replaces `dashboard --terminal` and the `trk herdr` panel commands. Filter by tag, sort active work, group by epic and fold sections in the browser. Herdr launchers, existing sessions, JSON snapshots and long polls remain supported. [Retire old panels manually](docs/herdr.md); upgrades leave your files alone.
- `trk dashboard --tailscale` shares the [full dashboard over private HTTPS](docs/install-upgrade.md#private-https-with-tailscale). **Pairing can authorize host code execution.** Only pair trusted devices. The configured home user has the same access as local; without a user email pairing is read-only. Stop older foreground servers and pair again.
- Console 2 and the [local API](docs/json.md#local-api) support filing, editing and triage as the configured home user. Review checkout trust, preview changes, reconcile stale drafts and retry lost responses with the original request ID. Without a user email pairing remains read-only. The API also supports lease renewals and scoped run delegation.
- Console 3 adds [session controls](docs/json.md#session-controls). Choose a launch destination, review trust and landing, follow a specific attempt, send marked text, submit waits or authorize the original waiting session to resume. Stopping the dashboard does not stop launched sessions.
- Console 8 replaces web Focus with [Terminal](docs/sessions.md#from-the-browser) for the current running or waiting local Rex pane. Pairing a human grants **shell-equivalent access**, including history, locally and over private HTTPS. Tested stream pair: Rex 1.0.1 (API 31) and bundled libghostty-vt 1.1.0. Other launchers keep their recorded Send, Resume and CLI attach routes. Restart the dashboard with the matching binary and pair again.
- Console 4 adds [automation controls](docs/json.md#automation-controls). Expand Queue to inspect schedules, gate receipts, worker slots, selection and supervisor output. Paired humans can confirm queue and worker changes separately, including binding a worker to a Rex session.
- One human-controlled queue now runs independent gates concurrently. Set `[queue] concurrency` and named `[queue.pools]` in the installation. Local landings serialize per repository. Custom gates default to exclusive execution; use [gate locks and pools](docs/waiting-and-queue.md#gate-locks-and-pools) to share deployment targets safely. CLI JSON v13 reports running gates as arrays instead of a single current issue.
- The dashboard **Queue** tab shows concurrent gates, elapsed time, upcoming deadlines and pool usage. Follow linked holders to see why a landing is blocked without clearing board filters. Read-only sessions can inspect progress too.
- Repository workers stay scoped to their checkout. Recovery and cleanup use recorded identities, not the current directory. Follow the [human cutover and rollback procedure](docs/install-upgrade.md#human-cutover-runbook) before replacing a coordinating binary.
- Every local server start resumes the human-enabled queue and workers. **Even `list`, `ready`, `show`, `whoami` or a dashboard snapshot can trigger automatic merges.** `server stop` preserves intent and sessions. Human `queue stop` disables checks across restarts without stopping workers. One-shot passes and foreground `--watch` remain available.
- SQLite **31** adds durable queue reservations. Per-user SQLite 30 requires a [drained, backed-up server cutover](https://rodrigosetti.github.io/trk/install-upgrade.html#server-cutover); old clients cannot open the migrated home. Project databases through 29 require offline import. The archive includes `install-upgrade.md` for offline recovery.
- `trk import plan SOURCE... --output DIR`, `apply` and `verify` prepare an offline migration with historical ID lookup, full archives and an isolated candidate. Human-only `activate` retires old databases before cutover. `rollback` restores interrupted or unwritten imports and freezes rather than discarding new work.
- Offline import recognizes sealed schema-25 history in version 28–29 projects, including archived watcher evidence. Retired waits remain non-executable; validation copies are rejected.
- Both standard compositions default to research without a repository and change with one. Research, planning, operations and tracker configuration can use session scratch. `trk_config` now asks for `requested_change` and `validation_criteria`; user settings are never committed.
- `--repo PATH` selects the primary checkout’s optional, trusted `.trk/config.toml` over user settings. Inspect the result with `fields --verbose`, `whoami` or `agent check`. Issue previews use the stored checkout, not the current directory.
- `create` never infers a repository. Use `edit ID --repo PATH` to assign or switch checkouts, or `edit ID --clear-repo` to detach eligible open work. Type, answers and repository can change in one edit without losing history.
- `list`, `ready`, saved views, text search and epics span the installation. Filter by `--repo PATH` or `repo=none`. Dependencies use exact IDs across checkouts and unassociated work; filtered lists still name blockers outside the results.
- Herdr can reuse a primary checkout's space without a project database. Upgrade reviews distinguish both filing defaults and use each sampled issue's saved checkout, not the caller's directory.

## Project tracker updates after 0.1.0

- Added blocking, read-only `trk observe TARGET --timeout DURATION [--observer ID] --json` for another exact local issue's successful completion, with bounded timeout/cancellation, explicit abandonment errors and revision-bound evidence. Observation does not create durable waits, dependency edges or continuation authority.
- Closing an issue from its terminal dashboard details returns to the issue list instead of opening another issue's details.
- `trk graph ID -o release.svg` renders read-only dependency neighborhoods through Graphviz, with query selection, bounded upstream/downstream traversal, full-tracker readiness and ALL/ANY counts, and atomic SVG output.
- Release packages ship the full trk agent skill. Default project installs follow the package's skill across upgrades; install and managed launch preserve custom guidance, and separate bin directories support version pins.

## 0.1.0 — 2026-12-11

First public beta. Only a human creates and pushes `v0.1.0`, after the exact verified candidate has landed on `main`.

### Added

- The terminal dashboard keeps a plain trk/project header; the reusable monochrome track-switch artwork is available in `docs/media/trk-mark.svg`. Custom Rex tab artwork requires an icon API not exposed by Rex 1.0.1.
- Added an explicit, backed-up schema-25 migration tool for schema-28 dashboards. Legacy wait definitions and results remain immutable, non-executable history; validation copies retain and seal ownership, while offline cutover refuses active ownership and pending executable waits.
- The terminal dashboard highlights issue IDs, including inline references, in mint and teal adapted to the terminal's light or dark background; selected rows retain their selection and plain CLI output is unchanged.
- Standard launch briefings render original filed answers or legacy descriptions once, including agent overrides, while retaining type-specific completion evidence and custom-template inputs.
- The standard OMP harness now ships and loads a read-only assigned-issue extension by default: issue state, clickable stored links, fresh `/trk` details and event-driven refresh, with a documented opt-out and unchanged MCP registration.
- Project configuration now requires explicit `schema = 2`; unsupported and unversioned configs are refused without writes. Preview and launch use one compiler. Install accepts built-in local/GitHub bundles or explicit manifest files, not directory seeds; minimal installs also use schema 2. Historical issues and pinned routing are preserved, and supported launcher backends remain available.
- Human-tagged releases publish macOS 15 arm64 and Linux x86-64/glibc 2.35 archives, SHA-256 sums, and versioned notes only after both native packaged install/create/list trials pass; branch and manual runs exercise packaging without publishing.
- Releases include an inspectable, version-pinned per-user shell installer: platform detection, archive SHA-256 verification, and atomic binary replacement without sudo, shell rc edits, project setup, or migrations.
- Published the strict schema-2 configuration/bundle authoring contract, generated editor schema, and independent examples; unsupported legacy configuration requires explicit migration.
- Added distributable schema-2 standard harness adapters and light/normal/deep compute resources, with exact model/reasoning capability checks and documented overrides.
- Schema-2 library import graphs resolve explicit local/embedded manifests, typed public re-exports and bundle-local assets with source origins and canonical cycle diagnostics.
- Packaged `builtin:standard@1` with embedded contracts, roles, adapters, workflows and local/GitHub compositions: eleven shared active types, opt-in review, normal default compute, and branch-only verified merge or PR tracking.
- Interactive issue filing and editing present ordered, labeled multiline answer sections for schema-2 types, with named validation errors, atomic saves, and retained historical text on type changes; legacy descriptions remain editable.
- Valid issue type changes now save on the first editor exit, including from the terminal dashboard. Incomplete changes reopen with specific validation errors while retaining the draft and historical text.
- Standard branch delivery now uses replaceable `pr-merged` and `local-merged` bundle gates: read-only bound-PR observations, explicit unknown CI/thread facts, and journaled verification plus guarded local fast-forward with interrupted-publication recovery. No agent-authored polling command is required.
- Standard PR gates support explicitly allowed GitHub Enterprise Server 3.13+ hosts and Enterprise Cloud `ghe.com` tenants, binding origins, provider calls and displayed links to one accepted host. All four PR/review/CI/ancestry queries validate against the official versioned GHES 3.13 schema; host-specific queue authentication and configuration are documented. PR number remains the only input; no merge authority is added.
- **Breaking default:** the standard `pr-merged` gate now accepts the human merge decision for the bound PR after rebases or force-pushes. Review migration before upgrading; with the updated binary, set the inheritable gate-level `completion_policy = "strict_ancestry"` before selecting new contracts to retain revision continuity. Newly accepted contracts pin the policy and record accepted/final heads; existing waits and live session selections are not rewritten. See the PR gate migration guide.
- Waiting views identify manual and named-gate waits and show durable gate evidence, last-check times, pending work and separate wake/delivery recovery details without refreshing providers. Manual waits never execute; old shell-wait evidence is refused at the upgrade boundary rather than converted or executed.
- Standard-bundle conformance covers generic imported gates, replaceable provider/policy/display contracts, exact-result restart recovery and standard branch delivery through the public CLI, alongside the packaged-consumer trial.

- Local, per-project SQLite issue tracking with a CLI and shared agent skill.
- `trk show path:issue-id` reads another local project's issue without changing directories; relative paths use the primary checkout, `.:ID` selects the current project, and target trackers are never installed or upgraded implicitly.
- Agent launching in dedicated Git worktrees, with claims, leases, and session tracking.
- Durable managed run IDs survive tracker restarts and wait/wake cycles, with fresh claim authority on resume, separate worker ownership, retained outcomes and offline history. Replacements get new IDs; manual claims stay unbound and legacy launcher/host evidence is preserved.
- Durable local Rex admission and historical lifecycle handling use explicit server identity, shared project sessions and one-shot run registration that retains uncertain claims and capacity after lost replies or bootstrap crashes.
- Rex profiles launch native OMP, Claude, Codex and Pi directly with each adapter's model, reasoning, environment, instructions and briefing conventions preserved. Later sends, wakes and human resume deliver an explicit paste plus Enter to the pinned endpoint/block, avoiding swallowed submission keys in native Codex; success means delivery, not harness acknowledgement or completion.
- Removed the embedded pi-host runtime and host-only commands and configuration. Rex refuses pi-host, OpenCode and unsupported harnesses without substitution; historical pi-host records remain readable but cannot receive instructions or be redirected. Existing launcher choices are preserved.
- `trk run --query QUERY` selects one matching ready issue, including saved views and their ordering, with a no-write dry-run preview and no fallback on invalid queries, empty matches, or competing claims.
- `trk run --limit N` launches a one-shot ordered batch of ready issues, optionally filtered with `--query`, with side-effect-free previews, independent claims, and per-issue partial-failure outcomes.
- `trk run` now returns compact receipts for launches, dry-run previews and prepared runs, including batches; `--full` preserves the previous full output, and recorded launch-plan snapshots remain unchanged. Delivery status does not imply agent acknowledgement or completion.
- Human-only, idempotent `trk worker start NAME...`/`stop NAME...` with independently persisted intent, round-robin admission, durable per-worker failure backoff and `worker status`. One project supervisor serves workers and waiting checks without sharing the serialized condition lock; queue and worker lifecycle controls do not enable or disable each other.
- `trk worker start NAME --query QUERY --slots N` defines and starts a project worker in one human command, persisting the definition for supervision and normal lifecycle commands; identical starts are idempotent and conflicting definitions are rejected.
- Read-only `trk worker list`, expanded worker status and matching dashboard JSON expose configured/paused/enabled intent separately from observed liveness, capacity, selection, dispatch history and recovery guidance, including removed definitions with retained ownership.
- Terminal and Herdr Automation overviews combine selectable workers and independent Waiting checks, with occupied-slot issue navigation, explicit paused/full/down/launch-failure states, confirmed worker start/pause controls and read-only selection previews.
- Serialized waiting conditions for verification and landing, plus a live dashboard and Herdr integration.
- Dashboard snapshot `data.etag` and `trk dashboard --json --wait-change` long polling, with bounded timeouts and runner-liveness updates, without a server or lockfile.
- Store-backed Herdr **Waiting Queue** view in all placements, with issue details, copyable IDs, expandable output and a failed-only filter; `dashboard --json` exposes the latest 100 persisted runs with bounded output, including successes, retries and skips from external watchers.
- Persistent `trk queue run --watch` presence between passes, with heartbeats, bounded stale detection, re-exec continuity, independent multiple watchers, and shared dashboard liveness.
- Human-only `trk queue start`/`stop` with race-safe supervised detached startup and local watcher adoption, read-only `queue status`, and bounded `queue log` output with follow support; unexpected child exits restart after 10s with exponential backoff capped at 5m and reset after 5m stable running. Queue status and dashboards retain durable failure diagnostics and distinguish restarting from down; stop/disable cancels retries without recording a failure.
- Human-only `trk dashboard --revive-queue` opt-in recovery of enabled queues after reboot or supervisor loss, sharing start/stop serialization without enabling stopped queues or duplicating live local/remote runners and supervisors.
- Published queue-runner cadence, pass timing and current execution, with condition phases, ordered queue positions and median-duration ETAs in JSON, CLI and dashboards; Herdr Waiting Queue now shows Upcoming above history.
- Overdue waiting conditions now raise shared dashboard attention with elapsed due time when no live runner exists for over 60 seconds or an idle watcher ignores them for over twice its pause; serialized busy work remains exempt.
- Named-gate successful follow-up is one-shot per original session, independent of the failure-wake cap; only explicit human `resume --allow-pass-wake` grants another. Unavailable continuation reopens pending work, and failed delivery compensates only the exact restored claim, never a replacement.
- Reject statically unroutable wake-on-pass waits before releasing ownership; preserve structured wake diagnostics and recovery actions in condition history, notes and dashboard issue details, distinct from human-decision waits.
- Embedded installation seeds, configurable agents, harnesses, launchers, and prompts.
- Opt-in `trk install --guided` terminal setup for tracking or agents, with detected tools, shared-resource choices, landing and verification settings, and a no-write preview/cancellation flow. Existing configuration and scripted/JSON installs are unchanged.
- Explicit ID-scoped `trk gc --legacy-hc` recovery for independently verified historical hc sessions missing launcher profiles, with finished-session identity checks and append-only GC receipts.
- Replaced `default`/`minimal` presets with `local` (implicit merge) and `github` (PR), sharing implementer/researcher agents and `change` (default), `bug`, and `research` types. Existing config and legacy resources are preserved; see the upgrade manual for migration.
- Added the `ops` type and full-shell `operator` agent to both presets for recorded, verified running-service operations without worktrees or landing recipes. Destructive/irreversible work requires direct in-session approval; repository fixes become follow-up `change` issues.
- Added the `trk_config` type and dedicated full-shell configuration agent to both presets. It verifies the primary checkout on `main`, changes only project-local trk configuration, validates before any tracked-only commit, and closes directly without a merge or PR; existing customizations are preserved by normal installation.
- Configuration reference links and user-layer guidance in installed config and skill files, plus a manual link in CLI help.
- Project install provenance stored separately from configuration and reported by `install` and `whoami`; legacy projects remain unknown and missing custom sources are unavailable, without guessing a built-in preset.
- Read-only `trk upgrade` previews SQLite migrations, backup/restart implications and resource drift from recorded or explicitly selected install sources, with JSON output and no project changes.
- Native draggable list/details split in the Herdr dashboard, retaining pane sizes while browsing issues.
- Herdr issue details show labeled, selectable Markdown sections in filing order, preserving historical field names after type changes, with separate notes and readable legacy descriptions.
- Theme-colored issue-type badges in Herdr dashboard rows and details, with readable labels and stable colors for custom types.
- Aligned Herdr dashboard issue IDs, type badges, and text across sections, with wrapped titles and custom type names that stay within narrow list panes.
- Per-panel Herdr dashboard sorting by priority, updated time, creation time, or type, with direction toggles, `o`/`O` shortcuts, and an optional initial `sort` prop.
- Epic query filtering (`epic=""` for unassigned issues), epic sorting with unassigned issues last in both directions, and epic names in dashboard issue and dependency-edge JSON; list/ready JSON retains each issue's optional epic.
- Optional Herdr dashboard epic grouping within all five state groups, with ranked epic buckets, counts, unassigned issues last, an `e` toggle and initial `group` prop; flat rows show epic tags and blocked hints identify cross-epic blockers.
- Optional terminal dashboard epic grouping with an `E` toggle, per-state bucket counts and priority/age ranking, unassigned issues last, selection-preserving navigation, responsive dim flat-row epic tags, and cross-epic blocker hints.
- Focusable, collapsible terminal dashboard section and epic headers, with session fold memory, filtering that reveals folded matches, and indented grouped issue/continuation rows that reserve their narrow-pane gutter.
- A single installed Herdr `trk` layout with a fixed first dashboard tab for tracked non-worktree projects, a machine-owned `trk-tabs` companion, layout-scoped keyboard routing, and safe backups/migration of the former split/sidebar layouts.
- Independently collapsible Herdr epic subgroups, including No epic, with per-state fold memory across refresh/sort/group toggles, disclosure arrows separate from epic names, and keyboard navigation that skips hidden rows.
- Semantic terminal colors for `trk queue run` and `--watch`: highlighted issue IDs, condition activity, successes, waiting/retries, warnings, and failures, respecting existing color-disable and JSON behavior.
- Explicitly curated epics with create/list/rename/archive commands, cascading names, optional issue assignment and clearing in CLI/editor, archived-assignment validation, complete timeline events, and forward database migration.
- Agent epic context: briefings and templates expose membership and active epic descriptions; CLI follow-ups can select existing active epics. Shared skill guidance covers explicit epic curation and omitting assignments when none fits.
- Multiple project-approved issue tags can be assigned atomically through CLI flags or the issue editor, retained after definition removal, recorded in history, and read as sorted arrays in issue/dashboard JSON with the dashboard's configured instruction menu.
- Automatic consistent database snapshots before schema migrations, a stderr notice with the backup path, and retention of five automatic snapshots without pruning manual backups.
- Shared issue readers expose tagged content with original legacy descriptions or ordered named answers and filing-time provenance; named-answer writes validate atomically without converting old issues on read or unrelated edits.
- `trk fields [--type TYPE]` discovers schema-2 required answers for an explicit or default type; repeatable `create`/`edit --field name=text` supports atomic full-answer and type edits, and `trk show` displays filing-time labels in order without converting legacy descriptions.
- Read-only `trk queue schedule` with pretty and JSON views of runner status, running elapsed time, ordered queue positions and ETAs, future conditions, and stalled work, without executing conditions or taking the queue lock.
- Persisted per-project queue enablement, defaulting off, with human-only changes and attributed timeline events. `whoami`, `queue list` and `dashboard` expose additive schema-6 `queue` intent, live runner and running/working/stopped/down/unmanaged status; manual one-shot runs remain independent, while watchers that observe enablement exit when disabled.
- Per-issue incoming blocker modes: `all` (default) requires every blocker to finish as done, while `any` requires one; no blockers satisfies either mode. CLI create/edit accept `--blocker-mode all|any`, and issue details explain the policy and distinguish abandoned blocker edges.
- Optional authored issue difficulty (`small`, `standard`, `hard`) with CLI/editor create, edit and clear operations, attributed history and JSON/show details. Existing issues stay unset; priority, ready ordering and launch behavior are unchanged.

### Changed

- Field discovery now returns only the selected type and ordered required fields; use `trk fields --verbose` for full provenance. JSON schema 10 removes default `fields.origin`; consumers needing it must request `--verbose`. Agent gate briefings omit provenance and empty schema diagnostics; `trk gates --issue ID` retains full details.
- Fresh built-in installs prefer qualified local Rex for a detected native harness when no launcher choice exists, preserving shared choices and ordinary-upgrade profile order. tmux and hc remain selectable for new CLI, batch, worker and dashboard runs. Added an optional first-managed-run guide covering authentication, headless prerequisites, launcher limits and verified local landing.
- Managed and unmanaged agents now share the skill and CLI. Assigned issues are responsibilities, not permissions boundaries; cross-issue work retains agent attribution and ordinary claim ownership checks. Live harness processes renew leases without tracker traffic, and dead sessions release or expire normally. Original agents can report eligible conditionless-wait chat replies with `trk resume ID --chat-reply --message "reply"`; human resume also accepts `--message`.
- Standardized documentation, seed prompts, skill guidance, CLI messages and dashboard labels around the glossary's claim, waiting, session, blocker, cleanup, landing and turn terminology; no behavior changes.
- **Breaking (CLI and MCP ergonomics; no aliases):**
  - `trk unclaim` becomes `trk release`; MCP `hand_back` becomes `release`, and its result key `handed_back` becomes `released`.
  - `trk runs` becomes `trk sessions`; top-level `trk agents` is removed in favor of `trk agent list`.
  - `trk epic new` / `trk epic ls` become `trk epic create` / `trk epic list`; `trk dep rm` becomes `trk dep remove`.
  - Dependency add/remove require `trk dep add|remove ID --blocks ID` or the mirrored `--blocked-by ID`; positional endpoint pairs are removed.
  - `trk close --reason/-r done|abandoned` is removed: closing defaults to done, and `--abandoned` selects abandoned. MCP close `reason`, stored `close_reason`, and historical claim release reasons are unchanged.
  - `trk resume ID -m MESSAGE` becomes `trk resume ID --message MESSAGE` (or positional `MESSAGE`).
  - `trk claim --steal` becomes `trk claim --force`; forcing an owned claim creates a fresh claim and resets `wake_count`, while an unforced owned claim remains idempotent.
  - `trk run --fg` becomes `trk run --foreground`. Help consistently uses canonical verbs and names.

- Queue management uses `trk queue [list|schedule|start|stop|status|log|run|unlock]`; no subcommand lists the queue. Run accepts `[ID]`, `--all`, `--watch [PAUSE]`, `--dry-run`, and `--no-gc`. Herdr's tab is **Waiting Queue**, with a `view: "queue"` prop.
- Waiting execution settings move to `[queue] interval`, `timeout`, `max_wakes`, `gc`, and `gc_grace`; verification moves to `[run] verify`.
- Only blockers closed as `done` satisfy readiness; abandoned blockers no longer count. Existing issues migrate to `all`, so open issues previously unblocked by abandonment may no longer be ready. Mode changes and reopening blockers recompute readiness without changing sibling blockers.

- Split CLI command implementations and integration tests into topic modules; run decisions and condition-result handoffs now use typed serde views without changing CLI output or JSON.
- Herdr now displays trk-owned queue status and failure/backoff details, with **Start**, second-click **Stop**, and **Log** controls on **Waiting Queue**, including remote projects. Panels no longer supervise watchers or enable merges on load; legacy opt-in shows a one-time hint and old project-labelled local hc watchers are stopped on load.

### Fixed

- Claim, release, wait, resume and close no longer rewrite unchanged issue text in the search index. Existing databases receive the same optimization on upgrade; text edits and note search remain indexed.

- Keep MCP claim renewal alive during quiet active turns in omp, including a pending question after a tracker tool call, by advertising only handshake-era protocols. Real MCP disconnect still stops renewal and allows normal lease expiry.
- PR landing conditions now retry transient GitHub connection and timeout failures up to three times per run, then report the actual lookup error; authentication and permission failures still surface immediately.
- Herdr's **Unclaim** action now uses `trk release`, refreshing the issue after success and retaining CLI ownership checks and error hints.
- Failed migration retries now preserve historical recovery points and replace only one pending snapshot; five-snapshot retention advances only after a successful migration, without pruning manual backups.
- Scoped seeded omp MCP registrations to a per-session plugin instead of workspace auto-discovery; updated restricted tool names and documented selective profile migration and stale-registration cleanup without overwriting custom config or unrelated servers.
- Reconciled documentation with JSON schema 6, the seeded `change` default type, and MCP wait success actions and acknowledgements; no behavior changes.
- Fresh claims now refuse reuse of a launched actor on the same issue after expiry, reopen or replacement, with human recovery guidance instead of silently dropping wake routing; headless claims, active-claim idempotence and genuinely new sessions remain supported.
- Restored the Herdr dashboard's compatibility with JSON schema 5, retaining incompatible-version warnings and covering real current CLI snapshots, issue details, and ordinary note submission.
- Herdr Resume now passes required positional instructions to the CLI, including dash-prefixed text, while retaining human-only authorization and original-session claim restoration.
- Waiting conditions now retain only a bounded 4096-byte stdout/stderr tail, mark truncated output in JSON and notes, avoid per-condition log files on all exit paths, and remove legacy logs whose owner PID is gone.
- Fixed Herdr Run confirmations silently refusing to launch after an earlier command completed across a project or fixed-tab context change; pending commands no longer arm another confirmation.
- Launcher templates now expand placeholders only once, preserving literal placeholders in issue content and preventing re-expansion from corrupting shell quoting.
- The seeded hc launcher now requests JSON explicitly and binds its `address` rather than the entire JSON object; other launcher stdout contracts are unchanged. Invalid JSON launch responses retain the claim to prevent duplicate sessions.
- Brighter, larger Herdr state and epic headings in dark and light themes, with every top-level state heading in ALL CAPS and smaller counts preserving the hierarchy.
- Restored GC classification of historical claim paths: local primary-checkout claims own no disposable Git resources, and absent outside-root paths are reported as absent. Existing outside-root worktrees and branches held by stale Git registrations remain protected.
- Foreground `trk run --fg` now releases unfinished sessions' claims with an exit-status note, including on handled interrupts, without changing closed, waiting, handed-back or replacement sessions.
- Herdr issue rows now indent beneath rendered epic subheaders, including **No epic**, while preserving shared responsive columns; grouping off and entirely unassigned state groups remain flat.
- Human release permission errors now include the issue-specific `trk release <ID> --force` recovery command; Herdr shows CLI error hints in a wrapping status footer.
- Waiting queue recovery distinguishes recycled PIDs from live runners, retains surviving process-group protection, and offers audited human-only `trk queue unlock` recovery for stale or changed-host locks.
- Queue watchers retry failed queue cleanup with bounded backoff, exit non-zero if ownership cannot be released, and recover their own abandoned local lock only after its condition process group is gone.
- Working-session spinners in the Herdr dashboard now prefix the issue title instead of occupying a separate row; titles still wrap and links and other statuses remain below.
- The Herdr dashboard's wide list/details split now starts at 50/50 instead of a fixed list width, retaining user resizing and pane minimums.
- Restored CI Clippy checks with narrowly scoped argument-count expectations on GC helpers, preserving cleanup safety gates and opt-in legacy recovery behavior.
- Removed a redundant GC host-option conversion flagged by Clippy, preserving host matching and cleanup safety checks.
- Unified local PID probes without subprocesses; permission-denied processes count as alive. Hostname detection now uses a cached system call and treats unavailable or empty names as unknown.
- Fixed Clippy's collapsible status check in Herdr layout migration without changing status parsing or offline fallback.
- Removed transitive unmaintained `chrono` by pinning rmcp's upstream opt-out change and retaining the existing non-chrono MCP features; MCP tests pass on Rust 1.89.

### Removed

- Removed the trk MCP server, `trk mcp`, tool schemas and harness injection/status reporting. Unrelated user MCP servers remain supported. See the upgrade manual for surgical harness and prompt-override migration without overwriting unrelated settings.
- Removed the agent inbox: `trk note --to-agent`, MCP `messages_for_you`, the agent `inbox` setting, and both dashboards' note-to-agent actions. Use `trk send` for live steering or Resume to authorize continuation.
- Output schema version 5 removes `to_agent` from note JSON and history markers; old note events remain ordinary notes. The database migration drops the inbox table. Remove `inbox` from existing `.trk/agents/*.toml` before starting sessions.

### Beta compatibility and upgrades

- **Breaking:** removed raw shell waiting commands and their execution path, including `trk wait --condition` / `-c`. Use reason-only manual waits or discover eligible standard/custom project gates with `trk gates --issue ID`; branch delivery selects `local-merged` or `pr-merged`. `--every` and `--on-pass` apply only where the selected gate permits them. Use `trk queue run` and human-only `trk queue unlock` for queue execution and recovery.
- **Breaking:** legacy `[check]` configuration now fails with `config_invalid` and a migration hint. Move execution settings to `[queue]` and verification to `[run] verify`, then remove `[check]`; there is no fallback.

- The JSON envelope is versioned (`schema_version` and error codes); this candidate uses schema 10. The MCP server and its tools have been removed.
- Config keys, seed prompts, the database schema across versions, and the Herdr mod may change without notice.
- Finish active sessions and back up `.trk/` before upgrading. Follow the upgrade manual for supported configuration/database starting points and install sources; database migrations are forward-only, and downgrade compatibility is not guaranteed.

See the [upgrade manual](docs/install-upgrade.md) and [human release steps](docs/development.md#releasing-010).
