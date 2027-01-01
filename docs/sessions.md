## Agent sessions

New to managed execution? Start with the optional
[first managed run](first-managed-run.md): local Rex/native harness prerequisites,
human authentication and trust, then one real change landed through the queue.
Tracking issues alone requires none of this setup.

Use `trk ready` to choose from one graph across all checkouts and independent
work. The commands below are alternatives. Substitute your **exact issue ID**
for `04kq7`, keeping any prefix and leading zeroes. Do not pass `#` or an
abbreviation. For `--run`, set `run_id` to a full run ID from `trk runs`.

```sh
trk run                               # start the first ready issue
trk run 04kq7                         # claim as agent:<harness>:<uuid> and launch
trk run 04kq7 "Focus on the parser edge case" # one-time note for this launch
trk run --query 'type=bug priority<=P1' # start one matching ready issue
trk run --query '@open' --dry-run      # preview a saved view's first ready match
trk run --query 'repo=none' --dry-run  # preview independent work
trk run --limit 3                     # start up to three ready sessions once
trk run --query 'type=bug priority in (P0,P1)' --limit 3 --dry-run # preview the ordered batch
trk sessions                          # active and waiting sessions, terminal presence
trk runs 04kq7 --json                 # retained attempts and diagnostics
trk dashboard                         # live web console; paste the one-use terminal code
trk attach 04kq7                      # human: open the active or eligible waiting terminal
trk attach 04kq7 --run "$run_id" --json # human: open a specific retained attempt
trk send 04kq7 "Wrap up and finish"    # deliver a message, not a claim
trk reap                              # release claims with confirmed-gone local terminals
trk run 04kq7 --dry-run               # compact launch preview; claims nothing
trk run 04kq7 --dry-run --full --json  # full plan with resolved argv
trk agent preview std.agents.implementer --issue 04kq7 --json
```

**The issue selects the checkout.** `trk run ID` and `trk agent preview AGENT
--issue ID` resolve the exact ID in `TRK_HOME` (default `~/.trk`) and use its
stored repository or none. This applies separately to every issue in a batch.
For example, previewing API work from a web checkout uses the API checkout's
base, verification and landing policy. Selecting a checkout with `--repo PATH`
when filing needs no registration. It **automatically trusts** the primary
checkout's optional `.trk/config.toml`, even if ignored by Git or selected
through a linked worktree. Review unfamiliar checkouts before selecting them:
their settings can run commands on later launches and queue passes.
An unassociated issue ignores both checkouts. A missing checkout, invalid
catalog or incompatible workspace blocks that launch before it claims the issue
or creates a workspace. There is no fallback to the caller's directory.

`trk run` has no `--repo` override. To start one issue in a particular checkout,
use `trk ready --repo "$HOME/Code/api"` and then `trk run ID`. To keep selecting
from that checkout, define a [checkout worker](#named-workers). Blockers in
other checkouts or without a repository still count in either case.

Agent preview shows rendered instructions and briefing; it does not expose a tracker tool catalog.
`std.agents.implementer` assumes `[imports] std = "builtin:standard@1"`.
`trk agent list` shows prospective plans, not every exported agent; `trk agent
check` also validates declared exports. These commands inspect the user catalog
unless you select one with `--repo PATH`. Do not combine `--repo` with `--issue`.

Default schema-2 briefings show the assigned epic (up to 1 KiB of its active
description), not the active epic menu, and the latest three notes in chronological
order (up to 2 KiB per body). UTF-8-safe previews report omitted notes and bytes;
omitted history is not treated as reviewed. Retrieve complete notes with
`trk show ID --with notes --json` and the full epic catalog, including archived
epics, with `trk epic list --all --json`. Stored data and custom prompt-template
context remain complete.

An issue can carry **links** to what its work produced: a pull request, a preview, a document.
A session adds one with `trk link ID URL --json`. For example, after obtaining
the actual PR URL, use `trk link 04kq7 "$pr_url" -l "acme/api#12" --json`;
`trk unlink` removes it.
Use **Links** in the [browser dashboard](dashboard.md)
to open the stored URLs. Press `#` in detail for issue mentions; browser Back
retraces links without changing the dependency graph.

### From the browser

| Task | Browser controls |
| --- | --- |
| Find work | `B` for repository, `E` for epics, `T` for tags, `/` for text. `J`/`K` move between visible rows; Enter opens details. `Ctrl`/`⌘`+`K` searches all issues, including closed work. |
| Browse and manage epics | Open **Epics** to see descriptions, total and active counts, and empty epics. Selecting an epic opens its full issue history across checkouts. Paired humans can create an epic, **Edit** its name and description together, or **Archive** it without removing its members. Renaming does not rewrite saved filters or bookmarks. Archiving prevents new assignments; **Show archived** reveals the epic and its history. |
| Organize the board | Sort active work within each state and reverse the order. **Group by epic** nests issues under their epic, with unassigned work last. Activate a heading to fold it. Counts include folded rows. `V` opens saved views. |
| Check readiness | `G` in details opens the dependency graph, including blockers outside the filter. `Esc` returns to the issue, then the list. |
| File and start | `C` starts a new independent issue even in a filtered list. Select and review a trusted checkout explicitly. On ready work use **Preview launch**, check the destination, then confirm. |
| Steer | Select the exact attempt under **Sessions**. **Terminal** opens the current registered local Rex block. For other launchers use `trk attach ID --run RUN_ID` on the launcher host if supported, or inspect the original terminal directly. **Send message** uses the recorded launcher. Only **Resume session** authorizes the original live waiting session to continue. For a confirmed missing session see [human recovery](waiting-and-queue.md#human-authorized-resume). |
| Watch automation | Open **[Queue](waiting-and-queue.md#inspecting-the-schedule-and-locks)** for concurrent gates, pool usage and linked blockers, or **Workers** (`W`) for selection previews and occupied slots. Both tabs offer the supervisor log to paired humans. Pausing a worker does not stop its sessions or the queue. Starting the queue can land changes. |

Use `?` for shortcuts. Tab and Shift+Tab reach controls and links. The browser
does not inherit a terminal selection or automatically enable automation.

Treat **Terminal** as **shell-equivalent access** to the process and its history.
Opening it attaches immediately. Use **Fullscreen** for more room. Click or
type in the browser to size the pane to that view; switch back to the same
pane in Rex.app to work there. No tab selection or handoff command is needed.
Use one interface at a time: sizing does not lock out the other keyboard.
Neither typing nor sending a message restores a claim or ends a wait.

Tab, Esc and Ctrl+C go to the process. Scroll retained history with the wheel,
touch or Shift+Page Up/Down. **Latest** returns to the prompt. Ctrl+Shift+Space
moves focus to **Close**. Paste up to 16 KiB at once. Closing the panel or
switching issues leaves the process running. After a drop, choose **Reconnect**
for a fresh snapshot; check what arrived before repeating any input. An exited
process leaves its final screen read-only. See [compatibility](launchers.md#browser-terminal).

### Selecting ready work

Omitting the ID selects ready issues ordered by priority (P0–P3), then oldest
creation time, then ID, matching `trk ready`. The default is one session;
`--limit N` starts up to N distinct sessions in that order, with or without
`--query QUERY`. Inline filters and `@saved-view` plus extra terms narrow selection,
just like `trk ready QUERY`. Saved-view ordering applies; view fields do not change
the launch spec. A view's limit also bounds the batch (zero selects nothing).
Fewer matches start fewer sessions. This is a **one-shot launch limit**, not a
persistent concurrency cap; existing sessions do not count against it.

Limits must be positive. An ID cannot be combined with `--query` or `--limit`.
`--foreground` allows only a limit of one, including with `--dry-run` or `--print`.
These conflicts fail before any launch.

Readiness always applies: queries cannot select blocked, claimed, waiting, or closed
issues. Invalid queries, unknown views, and empty matches return an error without
launching any issue. The ordered selection is fixed before attempting the batch.
Each issue is revalidated and claimed independently just before preparation;
the batch never reserves all selected issues at once. A competing claim or a
new blocker fails only that attempt, without selecting a replacement.
Later selected issues are still attempted. Successful launches are never undone.
An unconfirmed launcher response can retain that issue's claim to prevent duplicates;
inspect the per-issue error's hint before retrying.

`--dry-run` previews the ordered selection without persisting claims, creating
worktrees, writing session files, probing launchers or executing configured
commands. Launcher availability remains unresolved. `--print` instead prepares
and claims each issue without starting its session. Neither mode proves harness
authentication, receipt of a briefing, or an unattended lifecycle; a prepared run
is not a running session.

By default, `trk run` returns a compact receipt: issue/run identity, nullable
repository, actor, agent, harness, routing, model/reasoning, workspace, worktree,
base, session directory, terminal, launcher, status, warnings and briefing delivery.
Compact previews include `manifests` and have `run_id: null`. Statuses
are `preview`, `prepared`, `started` or `exited`. Started receipts also retain
`briefing_sent`. Delivery describes launcher delivery, not harness acknowledgement
or completion. Receipts omit prompt text, detailed provenance, execution details and `plan`.

Use `--full` for the full redacted output: previews and `--print` return the
plan at the top level; started and foreground exit results contain it under `plan`.
This only changes returned output, never the persisted snapshot.
Inspect recorded plans with `trk log ID --json` (`payload.launch_plan`) or
`trk show ID --verbose --json` (`launches[].plan`). `trk runs ID --json` and
`trk show ID --with runs,claims --json` inspect retained run/claim history and
diagnostics, not a freshly compiled replacement for the recorded plan.

With `--limit` greater than one, JSON returns ordered `results`, each with `issue`,
`status` (`preview`, `prepared`, `started`, or `failed`), and either launch `data`
or an `error`. Each successful `data` is compact unless `--full` is supplied.
Any failed attempt makes the command exit nonzero using the first failure's exit
code; all outcomes remain available in `error.results` (or in pretty output).
A limit of one returns the single receipt or full result without a batch wrapper.

### Continue an existing branch or pull request

An imported link or historical run is not a checkout selection. Preview the
work explicitly against the issue’s stored repository, even from another directory:

```sh
trk adopt 04kq7 --pr https://github.com/owner/repo/pull/42 --dry-run --json
trk adopt 04kq7 --pr https://github.com/owner/repo/pull/42 --json
trk show 04kq7 --with runs --json
trk run 04kq7 --dry-run --json
trk run 04kq7 --json
```

`--target REF` passes a reference to the selected landing’s read-only
[resolver](config-schema-2.md#delivery-target-resolvers). The reference need
not be a URL. The example uses the standard GitHub bundle and the `--pr`
spelling of `--target`. Other bundles can use different references, inputs
and identity rules. A landing without a resolver supports only branch adoption.

For an existing **local branch without a PR**, use `trk adopt 04kq7 --branch
feature/existing --base main --dry-run` instead, then omit `--dry-run` to apply.
The base must match the selected branch workflow. A PR URL takes no overrides:
the trusted GitHub host, repository, open PR, source branch and head must agree.
Authenticate `gh` for that host first. Fork adoption is not supported. An
advertised PR branch absent locally can be fetched on apply. A divergent local
branch must be reconciled manually, never reset by adoption.

Anyone can preview. Only a human outside a managed run can apply to ready,
open, unclaimed work. Finish existing waits, resolve uncertain starts and
release active ownership first. Applying prepares a dedicated linked worktree
beside the conventional one. Another issue cannot claim that checkout, a
subdirectory or a parent, even during preparation. Conversely, an overlapping
active claim blocks adoption. A branch already checked out elsewhere is refused
with its path: inspect it and release the branch manually only if safe. No
checkout is borrowed, moved or cleaned. Preserve partial preparations; after an
interruption preview and repeat the same command. Recovery rechecks the registered
checkout, clean index, branch and provider before publishing. If they disagree,
resolve the reported discrepancy first. A previous binding remains in effect
until publication. Repeating the same adoption does not create another revision.
Returning to an earlier branch still requires its original delivery target;
switching branches cannot remove or replace that target. If inspection of the
outgoing workspace fails, the preview reports the error. You can still switch
away, but trk always checks the destination, even when reusing a checkout.

If a **published checkout is gone**, inspect `git worktree list --porcelain`
in the issue’s repository. Only after the old path is absent and unregistered,
preview the original adoption with `--reprepare --dry-run`. A human can omit
`--dry-run` to prepare a fresh path and publish a new revision. This does not
prune registrations, replace directories or erase history. After an interruption,
repeat the same command including `--reprepare`.

If an **interrupted preparation** cannot be finished, for example because the
target was closed, preview `trk adopt 04kq7 --abandon-preparation feature/existing
--dry-run`. Check the reported path and preserve any work there. With the issue
open and inactive, a human can omit `--dry-run` to release just that branch’s
pending reservation. This is recorded in the issue’s events. It does not contact
the provider, delete a checkout or remove any published binding. Git still
protects branches checked out elsewhere.

Adoption neither starts automation nor modifies a PR or upstream branch. Launch
normally for a fresh claim. Verify the actual work before submitting the selected
gate. Old tests, PR links, waits and receipts remain history. A new launch
will refuse a missing or replaced checkout, policy drift or an incompatible PR;
it will not silently fall back to `trk/04kq7` or open a replacement PR.

A replacement session following a prerequisite wait may continue local edits
and unpublished commits in the same registered checkout, even if the remote
head moved. This does not relax admission checks for a new adoption or grant
delivery credit. A successful completion wake still requires the accepted
local commit.

### Workspaces and configuration targets

The agent for a run is `--agent` (a one-off override), else the catalog route's agent.
Both standard compositions activate eleven types; repository changes use
`implementer`, research and plan their own roles, ops `operator`, and trk_config
its dedicated [configuration role](config-schema-2.md#packaged-standard-compositions).
The route's workflow selects worktree policy; resources come from explicit
manifests, not `types/*.toml` discovery. `--agent` does not override that policy.
In `trk run ID --dry-run --full --json`, inspect `issue.repository`,
`provenance.manifests`, `base`, the selected route and `landing_kind`.
`workspace.kind` is policy; `workspace.cwd` is the planned launch directory.
`workspace.worktree` and `workspace.configuration` are paths when applicable,
not booleans or proof that a worktree or file exists.

| Workflow workspace | With a repository | Without a repository |
| --- | --- | --- |
| `issue_worktree` | Isolated issue Git worktree | Invalid |
| `project_root` | Primary checkout | Invalid |
| `session_directory` | Per-run scratch | Per-run scratch |
| `repository_or_session` | Primary checkout | Per-run scratch |
| `tracker_configuration` | Primary checkout; target `<primary-root>/.trk/config.toml` | Per-run scratch; target `TRK_HOME/config.toml` |

Repository changes create or reuse a worktree at
`TRK_HOME/worktrees/<repo-id>/<ID>` by default. New `trk/<ID>` branches start
at the selected checkout's resolved `[run] base`; existing recorded issue
branches are reused. The session starts at the worktree root, even if you
selected a subdirectory. Only the user manifest can override `[run] worktrees`.
A custom root uses `<root>/<ID>`; relative roots resolve from `TRK_HOME`.
`trk/04kq7` is a Git branch, not a CLI issue ID.

Each run has its own `TRK_HOME/sessions/<run-id>` directory. Workflows that
use scratch start there, not in the user's home, the tracker root or the
invoking directory. Standard research, plan and ops use `repository_or_session`
and never acquire a branch landing. For example, an unassociated researcher
can record notes and links, wait on `timer` or `blockers-satisfied` discovered with
`trk gates --issue ID --json`, or close with its findings.

For `trk_config`, only the target manifest is writable, not its directory,
imports or runtime state. Never commit user settings or substitute a user
edit for a missing repository override. For repository settings, verify the
primary checkout and configured base before editing and again before committing
only changes to already tracked settings. After the final edit, require
`trk agent check --repo PATH --json` for that repository. For user changes,
check the user catalog without `--repo` and every accessible affected repository
with it. Inspect representative issue previews and full dry runs in those
contexts. Record unavailable contexts and reasons; failed checks or insufficient
evidence block completion.

Gate execution context is separate from launch cwd. Executable handlers use their
pinned declaring directory and trusted accepted context, not a shell command in
an inferred worktree. Local landing requires an actual issue branch/worktree;
a session directory or primary-checkout cwd is not proof of landing authority.
Manual waits have no execution directory or handler.

Preview and launch validate the same configured worktree target before writing
session files or claiming the issue. A dirty target is reused only when Git
registers it as a linked checkout of this repository on the exact issue branch;
staged, unstaged, untracked and ignored files are left intact. The primary checkout
is never reused as an issue worktree.

If the branch is registered elsewhere, both paths are reported instead of
launching. For an existing checkout, first confirm it is not in use, then an
operator may run `git worktree move <registered-path> <expected-path>` and retry.
A missing directory or stale registration requires manual inspection and recovery.
trk does not automatically adopt, move, prune, reset, clean, stash or force a checkout.

The operator performs work on a running service (deploy, rollback, migration,
credential rotation or incident investigation), not a repository change to land.
It records the initial state, notes every state-changing command before execution,
and verifies and records the result. Before destructive or irreversible work it
asks the user in the session and proceeds only on their authorizing answer; this
approval does not use trk `wait`. Rather than editing repository code or config,
the operator files follow-up `change` issues with an explicit `--repo PATH`.
It closes with the outcome and evidence; its instructions include shared tracker
rules but no landing recipe.

For custom prompts, guard repository-only settings with `{% if issue.repository %}`.
Without a repository, `verify`, `config.run.verify` and `config.run.worktrees`
are null. With a repository, an unset verification command is an empty string.

Compute selection comes from `[compute.by_difficulty]`, falling back to
`[compute] default` for an unset or unmapped difficulty. The compute profile
selects the harness adapter, model and reasoning; agents define role instructions,
tools and integrations, not model defaults. `--harness` overrides only the adapter,
and `--model` overrides only the model for this run. Model IDs are not translated
between adapters. With no model selected, the harness chooses its own default.
See [standard compute](standard-compute.md) for profiles and capability checks.

`trk run <ID> --foreground` runs the harness in the current terminal. When it exits,
trk ends any active claim still held by that session and records a note with
the exit status, making unfinished work ready to run again. If the agent already
closed, waited or released the issue, or another actor holds the claim, nothing changes.
Failure to spawn the foreground command also ends the claim. On SIGINT,
SIGTERM or SIGHUP while waiting, trk forwards the signal to the harness, allows
up to two seconds for it to exit, then kills it if necessary before ending
its claim. SIGKILL or a process crash cannot run this cleanup; normal lease
expiry remains the fallback for those terminal-less claims, which `trk reap`
cannot classify.
Foreground is an attended alternative, not a promise of durable launcher-based
attach, send, resume or automatic wake support after the harness exits.

Managed and unmanaged sessions use the same [trk skill](#agent-skill) and CLI.
The briefing carries the issue's named filing answers (or historical description),
recent notes and epic membership. Prompt templates receive
`issue.content.kind`, `issue.content.answers` and saved `issue.content.fields` for
named content, or `issue.content.text` for legacy content; `issue.description` is
available only for legacy content. Membership and the menu are `issue.epic` and `epics`.
`issue.repository` is an object or null. Guard checkout-only text with
`{% if issue.repository %}` before reading `issue.repository.primary_root`;
`project.root` and `base` are null without a repository. Use `cwd` for the
workspace and `workflow.configuration` for the optional target. Preview both
contexts for types that allow either. Read current state with `trk show ID
--json` and record findings with `trk note ID "finding" --json`.

Before filing follow-ups, inspect existing issues and `trk epic list --json` to
reuse matches and select an epic only when relevant. **Follow-ups never inherit
a repository**, even inside an issue worktree or when linked to the parent.
For repository work, use the same explicit `--repo PATH` for field discovery
and creation. Use `--repo .` only in the intended checkout. From scratch, name
the checkout explicitly. For no repository, omit `--repo` on both commands.
Supply the title separately and repeat `--field NAME=TEXT` for every required
answer under the session actor. For example, with the standard composition:

```sh
trk fields --repo "$HOME/Code/api" --type change --json
trk create "Add claim expiry coverage" --repo "$HOME/Code/api" --type change \
  --field scope="Cover expired claim handling in the CLI." \
  --field acceptance_criteria="Expired claims become available; live claims remain owned." \
  --json

trk fields --type research --json
trk create "Compare lease policies" --type research \
  --field question="Which lease duration best balances recovery and continuity?" \
  --field scope="Compare published defaults and renewal strategies." --json
```

`-d` does not substitute for named answers. Historical descriptions remain
readable with `trk show` and editable with `trk edit ID -d "text" --json`.
An assigned issue does not expand authority. Agents can inspect and maintain
related work within their role without switching identities or stealing claims.

Managed sessions receive the absolute `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID`.
Preserve all three unchanged across tools and shells. Before assigned work,
when switching tools and after every wake or resume, run these through the
actual execution path before writing files or mutating tracker state:

```sh
trk whoami --compact --json
trk show 04kq7 --with notes,runs,claims --json
```

Check `home`, `db` and `actor` in `whoami`. Its default `repository: null` describes
catalog selection, not the assignment. In `show`, verify the issue, notes,
blockers, saved repository, run workspace and your exact active claim. Match
`claim.run_id` to `TRK_RUN_ID` and `claim.authority_generation` to the current
generation of that run. Stop if authority is missing, expired or replaced.

The Codex adapter sets these values with `shell_environment_policy.set` without
replacing your `include_only` policy. Claude Code receives them via `--settings`.
The OMP issue helper pins the trk executable and session identity, but only runs
`trk show ID --json`. Use the CLI for claim history and mutations.

Unmanaged agents must establish a stable `agent:<harness>:<session-id>` identity
when it is absent, using
`export TRK_ACTOR='agent:<harness>:<session-id>'` or the same `--as` value on every
command. Use the real harness and a unique session ID (generate a UUID once if
needed), then verify with `trk whoami --compact --json`. Do not silently use the configured
human fallback, substitute a human actor, or rotate identities to bypass refusals.

`trk wait ID --reason "pending work" --json` ends the claim, not the terminal.
`trk send` and `trk attach` use that waiting terminal when no active claim exists;
an active claim always takes precedence. Waiting leases are historical and `reap`
skips them. For any wait, a human can ask the original waiting agent to continue
directly in that chat. The agent reports the unmarked reply verbatim using
`trk resume ID --chat-reply --message "verbatim human reply" --json` and verifies
the restored claim before working. If `outcome` is `queued`, stop and wait for
later delivery; no claim has been restored. This is agent attribution, not human CLI
authorization; it supersedes the wait without satisfying a gate. The deprecated
`[wait] chat_resume = false` still requires the separate human
`trk resume ID --message "decision"` path. Never substitute a human actor or
manufacture a reply.

Session liveness comes from the recorded terminal. A recorded
launcher profile, a known claim host matching this machine and a nonblank terminal
are required; otherwise liveness is unknown. Unnamed historical or non-launcher claims
cannot use launcher-based attach, send, CLI resume or automatic wakes;
trk never assigns them today's launcher. The Herdr driver discovers exact terminals;
other argv profiles use optional `exists` argv: exit 0 means live, a nonzero
exit means gone, and command errors or a missing/empty operation mean unknown.
Unknown sessions are not woken, resumed, replaced by resume or reaped; a gate
requiring follow-up instead reopens the issue with evidence. Wakes and human
resume require the pinned profile's `send`. Chat resume does not probe terminal
liveness. A confirmed-gone local session may qualify for a
[queue replacement](waiting-and-queue.md#gate-execution-and-restoration).
For native Rex, liveness and delivery instead use the recorded local endpoint
and registered owned block. Neither that address nor successful terminal delivery
proves harness conversation identity or receipt. Resolve harness onboarding,
authentication, trust and modal prompts through human interaction.

### Rex tab names and attention

New managed Rex tabs are named once: **full issue ID · issue title**. Long titles
are shortened and control/direction characters removed. Your manual tab name
survives waiting, resuming, and recovery; issue edits do not rename an existing tab.
Servers without creation-time labels retain their normal names.

Rex's [Program Status Protocol (OSC 7501)](https://www.superlogical.com/rex/docs/build/program-status)
provides native activity and needs-input indicators on unfocused tabs. The native
harness must report its own working, idle, question, approval, and login events.
A live terminal or claim is not evidence of work. trk does not scrape output,
simulate activity, or configure hooks in native harnesses. Support varies by
harness/version; a silent harness has no inferred activity indicator.

The original Rex supervisor reports a separate run-scoped lifecycle record:
manual human-decision waits need input; automated gate waits are quiet; resuming
clears trk's wait/error indication without claiming the harness is working.
A stopped failure reports error; a confirmed successful issue closure reports
done. Successful process exit alone never means the issue is complete.
Active gate repair uses the harness's native activity, not the earlier gate error.
trk never clears other programs' records or uses status to change focus or send
terminal input. Native harness completion records describe their own turns, not
issue completion.

Presentation is best-effort and does not authorize work or change launch/lifecycle
results. It requires the original supervisor's live Rex PTY; after that supervisor
or Rex terminates, later tracker outcomes cannot update that terminal. A restarted
shell is not a resumed harness. Unsupported metadata is ignored, non-Rex launchers
are unchanged, and tracker history remains the source of lifecycle evidence.

If an operation is unsupported, inspect the pinned profile and retained run;
do not switch today's default to redirect the old session. Restore access or
repair the original profile where possible. A human may reopen a waiting issue
for a new tracked run after reconciling the old session; an uncertain launch
must be reconciled before releasing its claim or starting a replacement.

For legacy tmux, hc and Herdr delivery, `[launcher] send_delay` waits before an
initial briefing sent by terminal input (default 5 seconds). Sends use `send_retries` total attempts
(default 10; `0` means one attempt), with `send_retry_delay` seconds between
failed attempts (default 3).
Native OMP, Claude, Codex and pi on Rex receive their initial briefing as compiled
command arguments, not delayed terminal input. Later send, wake and human resume
use marked terminal text as an explicit paste plus Enter at the pinned endpoint and registered block.
These are launcher-delivery results only, not acknowledgements or completed turns.
Native Rex and legacy terminal delivery are wrapped in `[trk-delivery source=<source> actor=<actor>]`
and `[/trk-delivery]`; the actor is quoted and escaped. Such text never counts
as a human chat reply for `trk resume <ID> --chat-reply --message "verbatim human reply"`, even if a human invoked `trk send`.

`trk reap` leaves unknown sessions alone. Terminal presence does not prevent
normal claim lease expiry. Use `trk renew ID --json` for an ordinary claim
when a long-running task needs its lease extended.

Managed sessions renew their leases automatically. If a lease nevertheless expires,
the same live supervisor attempts recovery on its next renewal tick; no agent
command, token or human approval is needed. It restores the original assigned run,
actor, routing and wake count with a fresh claim and authority generation, without
starting a replacement.

Recovery requires the immutable process binding recorded at original launch:
the same supervisor host, PID and kernel process birth identity. Actor labels,
paths, run IDs or a live terminal elsewhere cannot substitute for that evidence.
The issue must be open and ready, its latest claim must have expired for that run,
with no current owner or intervening revocation or replacement. Worker-owned runs
also require their original worker definition and capacity in both that worker's
scope and the installation. A same-named worker in another scope cannot take
over. Unsupported process inspection and old sessions without original evidence
fail closed.

Process evidence is read from the local kernel on macOS and Linux and is bound
once by the original supervised launch, before its harness starts. This trusts
the local launch/bootstrap path and tracker database under the same OS account;
it is not a sandbox against code that can alter that database or the launcher.
Recovery never registers a new process binding or accepts caller-supplied PIDs.

The supervisor reports transient database errors and retries; a failed probe alone
does not prove ownership loss. Proven replacement or revocation is surfaced rather
than silently continuing as owner. Waiting ends the claim, not the session, and
ordinary waiting/resume/wake transitions are not ownership loss; they retain their
existing rules rather than triggering expiry recovery.

Managed sessions follow the current authority generation. Do not pin a
generation at launch; a stale explicit generation refuses. `--dry-run`
records no process evidence; `--print` prepares a run, with evidence established
when its supervised session starts.
Ordinary `claim` and `renew` are unchanged. Never reclaim a launched identity with
`claim`, `--force` or supplied session metadata. If automatic recovery cannot
restore ownership, inspect the reported error and ask a human to inspect
`trk show <ID>` before starting a replacement from their own shell. For waiting
issues, use the existing resume or wake path instead of reopening for a replacement.

### Durable runs

Every managed execution attempt has a durable `run_id`, separate from its issue,
claim lease, terminal address and launcher connection. `trk run --print` records
a prepared run; `--dry-run` records nothing. Ordinary `trk claim` remains valid
without a run. A manual launch owns no worker slot.

Waiting ends the claim, not the run. An authorized resume or condition wake keeps
the original run ID and creates a fresh claim with a new authority generation,
including after tracker restart. A replacement launch gets a new run ID even
when it reuses the issue's branch and worktree. Ended runs and stale authority
cannot renew, rebind or change the current claim.

Inspect retained attempts with `trk runs <ID> --json`. Compare the recorded
repository and checkout identity (if any), workspace, branch and launcher with
the actual session. A later `cd`, edited manifest or renamed checkout cannot
retarget a run. Use the recorded launch plan for recovery, not a new dry run.
Each attempt also records actor, harness, launch intent, optional worker,
authority generation and final outcome, alongside current diagnostics.
Attempts remain distinct after tracker restart, claim release, replacement
and launcher outages.
`trk show <ID> --with runs --json` (also included with `--with claims` or
`--with all`) retains the stored history without contacting a launcher or Rex.
Legacy upgrades retain recorded host and launcher evidence; unknown bindings stay
unknown. Plain manual claims are not converted into managed runs.

`trk attach <ID> --run <full-run-id> --json` selects exactly that retained run,
which must belong to the issue. It uses the run's recorded launcher and terminal,
not today's launcher preference, a title, or a replacement run. For Rex, the full
recorded block identity remains the target after moving it to another session or
renaming its tab or pane. The result includes `run_id`. Attach only changes focus:
it does not restore a claim, resume work or deliver instructions. Without `--run`,
attach still selects the active claim, or the eligible waiting session when there
is no active claim; it never silently falls back to an older attempt.

Run and session diagnostics keep independent facts separate:

- `terminal_presence` is `true`, `false`, or `null` (unknown) for the recorded
  terminal. Connection failures and unsupported probes are unknown, not absence.
  Pretty `sessions` and `runs` output labels these observations `present`, `absent`
  and `unknown`, not restoration or disconnection. They do not prove that a harness
  is running. Waiting session lease timestamps are marked `historical`; the claim
  has ended even if the terminal remains present.
- `harness_ready` is independently verified readiness, or unknown. A visible pane
  or bare shell is not proof of a running harness.
- `claim_authority` is `claimed`, `expired`, or `none`; presence and readiness
  cannot confer tracker authority.
- `waiting` describes the selected run's waiting state, independently of presence.
- `delivery` retains inbox receipts and the latest matching wake disposition.
  Queued, acknowledged and completed work remain different facts.
- `recovery` provides guidance when known; it does not automatically revive a run.

Rex OSC statuses such as done, error or blocked are presentation hints only.
They never close or reopen an issue, change a claim, prove harness readiness, or
acknowledge inbox delivery. Inspect tracker state and durable delivery receipts.

### Native Rex boundary

Explicit Rex profiles support only native `omp`, `claude`, `codex` and `pi`
invocations, using a matching native harness resource in the compiled configuration.
The compiled command retains model, reasoning, environment, instruction-file
and briefing arguments. Arbitrary commands and shell wrappers are refused.
Later requests use terminal delivery at the run's pinned endpoint and registered
block; success is launcher delivery, not harness acknowledgement or completion.
Legacy tmux, hc and Herdr behavior and launcher defaults are unchanged.

The trk-owned pi-host runtime and adapter have been removed. Historical runs,
inbox messages and receipts remain readable; they are not rewritten or migrated.
Historical pi-host sessions cannot be launched, restored or sent terminal input
as a substitute for their recorded delivery path. Inspect retained state with
`trk show ID --with runs,claims --json` and `trk inbox ID --json` before deciding
how to replace an old run.

## Named workers

A named worker fills a durable capacity bound from ready issues matching a query.
Define it in `TRK_HOME/config.toml` to select across the installation, including
unassociated work, or in the primary checkout's `.trk/config.toml` to select
only that repository's issues. Checkout scope applies before ordering and limits,
without hiding external blockers. Worker definitions are not inherited from
another scope or imported bundles. Each issue uses its own catalog, launcher
and workspace at dispatch.

For named operations a bare name selects the user worker, even inside Git.
Use `--repo PATH` for a checkout worker of the same name. Once recorded, its
`worker` key is `repo:<repository-id>:<name>`; you can pass that complete key
instead of a name and `--repo`, including to stop admissions for a missing
checkout. Select one scope per command. A preview of an unused checkout can
show `repo:unregistered:<name>`; this is not a reusable key. Use the path,
not a registration command.

```toml
[views.backend]
query = "type=bug"

[workers.backend]
query = "@backend priority<=P1"
slots = 2

[workers.visual]
query = "tag=visual-proof"
slots = 1
```

`query` uses the same filters as `trk ready`. Saved views resolve in the worker's
catalog; their ordering and limits apply, but projected fields do not change
selection. `slots` is a required positive integer.

The optional user-only `[capacity] slots = 4` setting limits concurrent worker
execution across the entire installation. Manual `trk run` sessions do not
count. A lower limit blocks admissions, not existing sessions. Competing workers
must reserve the issue and both limits in the same transaction.

For `visual`, define `visual-proof` and its instructions in the `[tags]` catalog
used by each target issue ([tag configuration](configuration.md#project-approved-tags)),
then assign it with `trk edit ID --add-tag visual-proof`. Workers match stored
tags, not a worker-specific `tags` field. With the definitions above in the user
manifest, compare the ready matches, one-shot launch preview and capacity-aware
worker preview without launching:

```sh
trk ready 'tag=visual-proof'
trk run --query 'tag=visual-proof' --dry-run
trk worker tick visual --dry-run
```

The selector is rechecked before admission. Removing `visual-proof` before
admission excludes an issue from this worker; retagging after launch does not
cancel its session, release its claim, or free its worker slot.

```sh
trk worker tick backend --dry-run --json # inspect capacity and selected issue IDs
trk worker tick backend --json           # fill available slots once
trk worker start backend visual --json   # human-only: enable supervised admission
trk worker stop backend --json           # human-only: stop new admissions only
trk worker stop --all --json              # human-only: stop admissions for every enabled worker
trk worker status backend --json         # inspect intent, occupancy and retry timing
trk worker list --json                   # home definitions and retained workers from all scopes
trk worker list --repo ../api            # only API workers, including inactive definitions
trk worker tick backend --repo ../api --dry-run # requires API's own backend definition
trk worker destination backend --json # route mode and active fixed binding, if any
```

To define and start a worker in one human command, without editing config first:

```sh
trk worker start waiting-gates --query "epic=waiting-gates" --slots 1
```

Both flags are required together, with exactly one nonblank name and positive
integer slots. The query is validated before any definition or enablement is
written. The definition is saved atomically in `TRK_HOME/config.toml` or,
with `--repo PATH`, in the selected primary checkout's `.trk/config.toml`,
so supervision and normal list/status/stop/tick commands retain it after the CLI
exits. Stop leaves the definition and existing sessions intact; name-only start
can enable it again. Repeating the same query and slots is idempotent. A name
already defined with different query text or slots is rejected without overwriting
it, even when stopped; edit the defining manifest explicitly to change it.
Name-only starts of one or more configured workers remain supported.

Installing, importing or inspecting a checkout does not enable workers.
A real tick can launch even for a paused worker. It fills slots once without
changing worker or queue intent. No matches or full capacity succeeds with
empty `results`. Humans can opt workers into continuous admission with
`worker start NAME...`; repeating start or stop is idempotent. Intent is stored
separately from definitions, with the human's attribution and timestamp.

With Rex selected, each worker launch opens its own tab in a session named
for the issue's stored primary checkout folder, or `trk-independent` if
there is no checkout. This applies to supervised workers and one-shot ticks,
including existing workers whose configuration omits `rex_routing`.

Set `rex_routing = "fixed"` in `[workers.NAME]` to opt into a single saved
session. Use `trk worker destination NAME --json` to inspect the mode and
active fixed binding without contacting Rex. For a checkout worker include
`--repo PATH`. See [Rex routing](launchers.md#qualified-local-rex) for binding, refusal and
run inspection. Start, stop and destination rebind remain human-only;
existing runs keep their recorded destinations.

`worker stop --all` disables every enabled worker in this installation, including
workers whose config entries were removed. Add `--repo PATH` to stop all
workers of just that checkout. Existing active and waiting sessions
and waiting-queue state are unchanged. It succeeds with no enabled workers or on
repeated calls. Supply either one or more names or `--all`, never both.

### Retire an unconfigured worker

```sh
trk worker forget retired-name --json
```

Forget requires the selected name to be **disabled, unconfigured and free of
retained ownership**. Ask a human to stop an enabled worker and explicitly remove
its definition first. Active/waiting sessions, preparing reservations and
uncertain launches refuse cleanup; inspect `worker status` and the launcher rather
than discarding ownership. Agents may forget eligible workers, but start/stop
remain human-only.

Cleanup removes only that worker's persisted enablement attribution, last failure
(including retry timing) and last dispatch summary. It records the cleanup actor
in the global event journal. Historical attempts, issue/run journals, sessions,
worktrees, resources, other workers, the server and waiting queue are
unchanged. Lifecycle synchronization rechecks configuration, intent and ownership
and excludes in-flight admissions before deletion.

Pretty output reports `forgotten` or `absent`; JSON includes `worker`, `status`,
`removed`, `actor`, the removed metadata categories and history/resource retention.
Missing/repeated cleanup succeeds without adding another cleanup event. Ordinary
reads and server restarts do not recreate a forgotten name. Intentionally
configuring that name again creates a fresh, disabled worker with no old runtime
diagnostics; its historical runs remain available. Configuration alone never
enables it.

### Supervision and ownership
One local server per installation schedules enabled workers. Human `worker start`
starts or reuses that server. The Tailscale console uses the same local coordinator,
not another scheduler. Workers are visited round-robin, admitting at most one issue each
before any gets another admission. Overlapping selectors still claim each issue
only once. Dispatch runs separately from the gate queue: slow
verification does not block admission, and full worker slots do not block checks
or closing without an agent. A wake that needs an agent must regain capacity.

Starting the queue never enables workers. Starting workers never enables waiting
checks. Stopping a worker disables fresh automatic launches, not resumptions, waiting
checks or other workers. Stopping the queue leaves workers enabled and dispatching,
but stops automatic conditions. `trk server stop` lets admitted checks and launches
finish without ending running sessions or clearing enabled intent. Use
`trk server stop --force` to interrupt only server-owned checks. Every local server
start resumes enabled workers, queued continuations and the enabled queue.
Queuing a continuation, an ordinary issue read or a dashboard can start it and trigger
[automatic merges](waiting-and-queue.md#server-queue-lifecycle).

During upgrade, `conflict` means an older combined supervisor still owns
admissions. The server stays available but does not compete. A human should note
enabled workers and queue options, stop workers and queue with the old binary,
then use the new binary to start only the desired services. Do not delete locks.
Once the old owner exits, the server picks up still-enabled workers and checks.

`worker list` and `worker status NAME` distinguish configured-but-never-enabled
(`intent: configured`), explicitly paused (`paused`), opted in (`enabled`), and
removed definitions (`unconfigured`). Observed `status` is `disabled`, `down`,
`running`, `backoff`, `conflict`, or `unconfigured`; enabled does not imply a live coordinator.
They show the query, slots, occupied/available capacity, selected issue IDs,
outstanding attempts and diagnostics, last dispatch, last failure, retry timing,
and a suggested next action. Removed definitions remain visible while persisted
intent or ownership exists; an entirely unknown name returns `not_found`.
List and status also include the independent waiting queue state. Dashboard JSON
uses the exact same worker rows. These reads never launch, expire claims, recover
reservations or migrate the database.

Launch/preparation failures back off independently per worker: 10 seconds,
doubling to a five-minute cap; a five-minute gap between failures resets the streak.
Failure diagnostics and `next_retry_at` survive server restart; stop clears
pending retry timing without erasing the last failure. Other workers continue
during backoff.

If the server cannot start a queued continuation, only that request backs
off on the same schedule, even for a paused or one-shot worker. The issue
notes record the failure and retry time. The request survives restart and
regains priority when eligible. While it is backing off or a conflicting
delivery is unresolved, other work can use the slot.

An explicit release by a worker's agent frees the slot immediately but defers
automatic launches of that issue across all workers for five minutes. Other ready
matches can use the slot. Worker status and the Automation console show the
deferred issue and when it becomes eligible again, including after a restart.
Once it is safe to continue, `trk run ID` can start that ready issue sooner.
An explicit `trk worker tick` and its preview also bypass this automatic cooldown.

After server loss or reboot, check `trk server status` and `trk worker list`
before `trk server start`. Retained attempts prevent duplicate launches.

Unlike `trk run --limit`, capacity persists across commands. A reservation,
launch (including an uncertain launch), resumption in progress or active run
uses one slot on its worker and one against the optional installation limit.
Changing the query does not evict an owner. Closing, releasing, supervised
harness exit or normal started-claim expiry ends the attempt.

A manual or gated wait frees both slots but retains session ownership.
If the session waits before startup is confirmed, the launch still occupies
both slots until confirmed or reconciled. A worker can therefore own more
sessions than it has slots. `worker status`
separates `owned` from `occupied`; `attempts[].occupies_slot` identifies the
current consumers. `resumptions` lists queued issue IDs, including pending
replacements even if the original attempt ended. These requests use no slot.
Eligible resumptions take priority over fresh launches, including across
workers sharing the installation limit. `available` and dry-run selection
show what is left for fresh work, not just `slots` minus `occupied`.
The local server resumes pending work across restarts even for paused workers.
Concurrent ticks cannot exceed a worker's slots or launch the same issue twice,
including when different workers' queries overlap.

Dry-run is read-only: it reports selected issue IDs and outstanding attempts,
without resolving launch specs, claiming issues, creating worktrees or session
files, or invoking launchers. A real tick uses the normal type, agent, harness,
launcher and worktree configuration.
Single runs, batches, workers and dashboard starts share launcher selection.
Explicit tmux and hc profiles remain valid choices for new runs; existing runs
retain their pinned routing. Headless supervisors need executable `trk`, launcher,
harness and verification tools on their PATH, plus the local user's credentials.
Interactive shell aliases and a successful dry-run establish neither. Native Rex
workers require the explicit local Unix endpoint and a validated per-worker
destination; remote viewing is supported, not distributed execution.

### Two-worker operator walkthrough

For example, configure two disjoint selectors in `TRK_HOME/config.toml`
to admit matching issues from **any** repository:

```toml
[workers.backend]
query = "type=bug"
slots = 1

[workers.frontend]
query = "type=change"
slots = 2
```

From a human shell, preview without enabling anything, then start both:

```sh
trk worker list
trk worker tick backend --dry-run --json
trk worker tick frontend --dry-run --json
trk worker start backend frontend --json
trk worker status backend
trk worker list --json
```

Before opt-in both rows are configured/disabled. A preview reports `preview` and
the ordered issue IDs, or `no_match`, `view_limit` (a zero-limit saved view), or
`full`, with empty results when nothing can be admitted. An installation with
no worker definitions or retained records has `workers: []`; a configured worker
with no ready matches remains visible with `selection.decision: no_match`.

Backend's first bug uses its only slot until the session enters `trk wait`
with its real verification-and-landing condition.
The built-in local landing recipe merges the base into the issue worktree,
verifies it, then fast-forwards the primary checkout; the GitHub recipe waits
for the PR to merge. Use the complete recipe in
[Waiting and the queue](waiting-and-queue.md), not a condition that only verifies.
The waiting bug and attempt remain visible while backend can start a second bug.
Independently enable
checks from the human shell:

```sh
trk queue start --json
trk queue status --json
trk worker status backend --json
```

A retry or passing close needs no worker slot. If the first bug needs repair
while the second runs, the wake is deferred. When the second frees the slot,
the eligible repair resumes before a third bug starts. The queue does not
repeat the landing to deliver that wake.

```sh
trk worker stop backend --json
trk worker list
trk queue status --json
```

Backend now shows paused/disabled, but its active or waiting issue is untouched.
Frontend remains enabled and can admit work, and the waiting queue keeps checking
and landing independently. `trk queue stop` stops automatic checks, not frontend.
If the server disappears, enabled workers show `down`, not paused: inspect
the diagnostics/log path before restoring admissions with `trk server start`.
Never blindly retry an uncertain launch; inspect its attempt diagnostic
and launcher first.

### Interrupted launches

Worker attempts persist through process crashes. `attempts` exposes each
outstanding attempt's `phase` and diagnostic: `reserved` means no launcher was
invoked, `launching` means it may have been invoked, and `started` confirms launch.
Ended attempts no longer occupy capacity and are omitted from this outstanding list.
A later real tick can recover a dead local reservation that never reached launch.
Dry-run does not perform this recovery. `trk reap` skips both reserved and launching
attempts: an absent prelaunch terminal does not establish that dispatch is safe.

The recorded terminal name can be a proposal until the launcher replies.
Even if the harness has already waited and exited, a late reply identifies
the original terminal for a liveness check, not a new grant of authority.
If the launcher disappears without an address, the proposed name alone
does not authorize a replacement or terminal cleanup.

A crash or failure after launcher invocation is **uncertain**, not permission to
retry. Such an attempt keeps its slot and claim, including past normal claim
lease expiry, until its outcome is resolved; unknown liveness is not evidence of
absence. Inspect `trk worker tick backend --dry-run --json` in the worker's
scope, `trk show ID --with runs,claims --json`, `trk sessions` and the recorded
launcher. If the session exists, let it finish normally. Only after ruling out
a running session or delayed start should the claimant or an authorized human
release an unresolved claim. Never use `--force` without explicit human
instruction. A subsequent tick may dispatch again. Do not blindly retry a
launch or delete database records to free capacity.

Worker JSON contains `worker`, `slots`, `occupied` (before dispatch), `available`,
`dry_run`, outstanding `attempts`, and ordered `results`. Results have `issue`,
`status` (`preview`, `started`, `failed`, or `skipped`), and launch `data` or an
`error` when applicable; previews contain selection IDs, not launch specs.
`occupied_after` reports capacity after the tick. A lost capacity/readiness race
is `skipped`, without selecting a replacement. A failed launch makes the command
exit nonzero; `error.tick` contains the complete tick result, with all outcomes
also in `error.results`. Other selected issues are still attempted; successful
launches are retained. Inspect per-issue errors and attempt diagnostics before recovery.

## Agent skill

`trk install` sets up the [trk agent skill](install-upgrade.md#refreshing-stale-generated-guidance)
at `~/.agents/skills/trk` by default. Release installations link to the matching package so
it updates when the package is upgraded; standalone binaries supply an embedded
copy. Existing custom paths and symlinks are preserved.

Configure its locations in `TRK_HOME/config.toml`:

```toml
[skill]
path = ".agents/skills/trk"       # "" disables skill installation
links = [".claude/skills/trk"]    # [] disables symlink creation
```

Paths are relative to the user's home directory, not the checkout or `TRK_HOME`
(absolute paths also work). Any number of links can point to the installed
directory. `trk whoami` reports skill status. Disabling installation or changing
these paths does not remove previously installed files or links.
Install JSON reports symlinks in `skill.links` as `{path, linked}` entries.

Managed and unmanaged sessions use the same shared skill, including from issue
worktrees and scratch. Launch does not copy it into checkouts or edit Git
excludes. Review stale checkout-local copies separately. Keep shell execution
available for the CLI; a harness policy that disables it cannot operate the tracker.
There is no trk MCP server or MCP tool allowlist. User-configured unrelated MCP servers
remain supported and are not removed by this cutover.
