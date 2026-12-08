---
name: trk
description: Use when the user tracks work with trk, the local issue tracker and agent launcher. Trigger when asked to find ready work, file or update issues, claim, close or reopen them, leave an issue waiting on a condition (a merge, a PR, a decision), run the waiting queue with `trk queue run`, add notes or blockers, query what is open, blocked or waiting, or start, watch and steer agent sessions with `trk run`. Managed and unmanaged agent sessions share this skill and the trk CLI.
---

# trk

trk keeps a project's work in a local database inside the project, in `.trk/`. An issue has a title, a description, notes, a priority, an optional difficulty, a required type (default from `[issues] default_type`, initially `change`) and one of four states. Use the `trk` CLI.

```
open → claimed → closed
                → waiting → closed   (its condition passed, or a human closed it)
                          → claimed  (condition wake, human CLI resume, or eligible same-session chat reply)
                          → open     (no live session, wake delivery failed, or a human reopened it)
```

## Managed and unmanaged sessions

Use this skill and the CLI in every session, including sessions started by `trk run`.
A managed session inherits `TRK_DIR` and `TRK_ACTOR`; retain them so commands resolve
the right project and record agent attribution. Your assigned issue is your
responsibility, not a permissions boundary: inspect other issues, maintain blockers,
file follow-ups with `trk create`, and coordinate related work as needed. Do not
steal claims or change actor identity to bypass lifecycle rules.
Managed launches also inherit `TRK_RUN_ID`; keep it intact. It identifies the run
but is not proof of the caller's original session.

In a managed session, when switching command-execution tools (including another shell),
carry the original inherited `TRK_DIR`, `TRK_ACTOR` and `TRK_RUN_ID` unchanged.
Before any tracker mutation or assigned file write through that path, run
`trk whoami --json` and `trk show <ID> --with runs,claims --json` there. Verify the
intended tracker, inherited actor/run, current claim and authority generation.
Do not assume the other tool inherits this shell's environment. If the original
managed context is missing or wrong, return to the known-good tool or stop and
report the mismatch; never accept a human fallback, mint a new agent identity,
copy authority from another run or reclaim the launched identity to continue.
These are required agent checks, not a promise that the CLI can distinguish an
otherwise identical human shell from an agent tool missing its environment.

Rex profiles support only native `omp`, `claude`, `codex` and `pi`
invocations through their matching standard harnesses or legacy configuration.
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

In an unmanaged agent session, `TRK_ACTOR` may be absent and the CLI would otherwise
default to the configured human. Do not accept that default as your identity.
Establish one stable `agent:<harness>:<session-id>` identity for this session before
issuing commands: export `TRK_ACTOR` or pass `--as agent:<harness>:<session-id>` on
every invocation. Use the real harness name and an existing unique session ID, or
generate a UUID once when none is available; reuse it throughout the session.
Check `trk whoami --json` to confirm the actor. Never overwrite a managed session's
inherited identity, rotate identities to escape a refusal, or substitute a human.

Use `trk show <ID> --json` for current context, `trk note <ID> "finding" --json`
for durable findings, and `trk link <ID> URL --json` for deliverables. End your
assigned turn with `trk close <ID> -m "outcome" --json` only when nothing remains,
`trk wait <ID> --reason "pending work" --condition 'repeat-safe check' --json`
for external work, or `trk release <ID> -m "what remains and why" --json`.
Omit the condition when only a person can decide. Keep autonomous follow-ups
agent-attributed, including work requested by a human.

## Rules

- Pass `--json` on CLI commands, but check exit status and keep stdout and stderr separate before parsing. Ordinary command results use `{"ok": true, "data": …}` or `{"ok": false, "error": {"code", "message", "hint"}}` (`hint` is optional). For a domain error, follow its hint when present; do not guess around it.
- Do not expect an envelope from `queue log` (raw log text, even without `--follow`; a missing or empty log without `--follow` succeeds with empty stdout), `queue run --watch` (human-readable progress), or help/version output. Use one `queue run --json` pass or `dashboard --json` for structured queue results.
- Invalid CLI syntax fails before JSON rendering: unknown options (such as removed `resume -m`), missing required arguments, or invalid option values produce stderr usage text and exit 2, with empty stdout even with `--json`. Read stderr and fix the invocation; do not parse the empty response or confuse it with a domain-error envelope.
- Never rely on the interactive editor: give the title and description on the command line. Long text goes through stdin: `-d @-`.
- Keep agent attribution for agent-issued commands; never substitute a human actor. Human-authorized resume must be run by the human, separately from the eligible same-session chat-report path.
- CLI state changes only through `claim`, `release`, `close`, `wait`, human-authorized `resume`, `reopen` and `trk queue run`. The same waiting agent can also use CLI chat resume for a conditionless wait when enabled. `edit` changes title, description, priority, difficulty, type, epic membership and blocker mode.
- Do not use `--force` or close someone else's claim unless the user asks.
- Issue ids look like `orch-4kq`; a unique suffix such as `4kq` also works.

## Orient

```bash
trk whoami --json                         # actor, project directory, database, id prefix
trk list 'state=open' --json                # open issues in this project
trk list 'state=waiting' --json             # waiting issues
trk show <ID> --json                      # description, notes, blockers, claim, waiting, derived
trk show ../api:api-4kq --json             # issue in an explicitly named local project
trk log <ID> --json                       # every change and note, attributed
```

`trk ready` lists open issues whose blocker mode is satisfied, ordered by priority (P0 urgent, P1 high, P2 normal, P3 low), then oldest first. `all` (default) requires every incoming blocker to finish as done; `any` requires one. Only `closed` with `close_reason: "done"` counts, never abandoned or waiting. No blockers satisfies either mode. Reopening a done blocker recomputes readiness; satisfying `any` does not mutate sibling blockers.

`not_installed` means trk has not been set up in this project. Ask the user before running `trk install` in the project's root: it creates `.trk/` (the database and config, ignored by git) and installs this skill. Each project has its own database; commands do not search other repositories.

`trk show path:issue-id` selects an explicit local tracker; bare IDs and unique
suffixes stay local, and `.:ID` selects the same project. Relative paths start at
the primary Git checkout root (the project root outside Git), not the invocation
directory or issue worktree. Qualified reads snapshot the database and WAL under
file locks without creating or changing target files or upgrading its schema.
An active writer can return `busy`: retry after the transaction finishes.
With no WAL-index file, snapshot locking needs read/write database permission,
but never writes target bytes. Missing projects, installations and issues report
errors; never install another project's tracker implicitly.

Fresh built-in installs without an explicit launcher choice prefer an already-running,
qualified local Rex for the first detected native harness (`omp`, `claude`, `codex`
or `pi`). Read-only capability probes pin its explicit Unix endpoint; they do not
install/start Rex or establish provider authentication, trust or harness readiness.
Rex is preferred, not required by either standard composition. Herdr, `hc`, tmux
and custom profiles remain supported alternatives. Set `[launcher] use = ["tmux"]`
or `["hc"]` while keeping the corresponding profile to select it for new CLI, batch,
worker and dashboard runs, regardless of Rex availability.
Ordinary upgrades preserve existing profiles/order; fresh installs inherit authored
shared launcher choices and profile records. Keep the original named profiles for
retained attempts; never repurpose a name or infer provenance from today's defaults
or a terminal label. A failed explicitly selected Rex endpoint never silently
falls through to another launcher/server.

Schema-2 installs select `[compute] default` for the first detected harness
(`omp`, `claude`, `codex`, `opencode`, `pi`); they do not copy adapters or write
`[harness] prefer`. OpenCode is not a native Rex harness. With no harness detected,
the composition default remains and install warns to edit `[compute] default`.
If no launcher is usable, select/configure a supported profile before launch, or
use attended `trk run --foreground`. `--print` only prepares and claims; neither
path promises unattended attach/wake/resume. Tracking workflows need no launcher.
See the optional [first managed run](https://rodrigosetti.github.io/trk/first-managed-run.html)
for authentication, headless PATH/endpoint, qualified versions and local landing.

New `trk install` uses `--bundle local` implicitly; `--bundle github` selects PR
delivery and requires authenticated `gh`. `--list-bundles` lists choices without
writes; `--preset` and `--list-presets` remain aliases.
Normal installs write full project/machine settings plus `schema = 2`,
`use = "std.compositions.local"` (or `.github`) and `[imports]`
`std = "builtin:standard@1"`, without copying agents, types or prompts.
`schema = 2` versions grammar; `@1` identifies the packaged bundle API, not fixed
contents or backward compatibility. Bundle exports, required fields, prompt
inputs, authority and workflow contracts may change between releases without a
new major. Review the current bundle and discover effective fields with `trk fields`.
Imports expose names; `use` activates a composition.
`--from FILE.toml` imports its canonical absolute path as `custom` and selects
`custom.compositions.local`. Legacy `--from DIR` retains recursive copying;
migrate directory seeds to an explicit manifest file. Custom-only and minimal
installs never implicitly activate standard. Minimal retains identity/base
settings and shared-user inheritance without local resource copies.
Finish sessions and back up `.trk/` before upgrades. Ordinary upgrades preserve
legacy configuration mode, custom data and resources; `--force` is destructive
explicit reseeding, not migration.
For mixed-launcher and skipped-release upgrades, review intervening migration notes
and check retained active, waiting, ended and replacement attempts, not just a
fresh-run preview. Preserve original routing, authority, history and unrelated
resources; changing launcher preference is not migration.

Preserved files can contain unusable removed references: explicitly update the
owning manifests/templates, routes, defaults and bindings, then inspect agent
checks/previews and issue dry-runs. Never substitute a different role, workflow,
landing or bundle version silently. Saved issues, answers/order, legacy text,
history and custom resources remain intact; do not invent answers or rewrite
historical content to repair configuration. Vendor a reviewed complete bundle
when exact contents are needed.

## Configuration

Project settings live in `.trk/config.toml`. User settings live in `config.toml`
under `$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise `~/.config/trk`.
Settings resolve per key: **built-in defaults < user < project**.
`trk whoami --json` shows the resolved user directory. Normal installs write full
project settings; remove project keys to inherit their user-level values.
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html)
for all settings and agent, type, and prompt lookup rules.

## Create

In legacy mode only the title is required, and `-d` supplies a description.
Schema-2 creation instead requires the selected type's named nonblank text answers
via repeated `--field name=text`. To discover required fields without creating an
issue, run `trk fields --type TYPE --json` (omit `--type` for the effective
default). The result includes ordered `fields` and their `origin`; an empty list
requires no answers. Write enough context to start cold.

Use the session's agent actor for all agent-issued commands, including when a
human asks you to create work. Establish that actor first in unmanaged sessions
as described above; the configured human fallback is not an agent identity.
Keep managed `TRK_ACTOR` intact and never substitute `--as human:...`, unset an
inherited identity or change actors to evade a refusal. Autonomous follow-ups use
ordinary `trk create` too.

Schema-2 creation examples (using the established agent actor):

```bash
trk create "Add claim leases" --json -p P1 --type change \
  --field scope="Expire crashed agents' claims before writes." \
  --field acceptance_criteria="Expired claims become available without stealing live leases."

trk create "Fix login timeout" --json --type bug \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out."
```

`trk edit ID --field name=text ...` replaces the complete answer set. Supply
`--type TYPE` and every target field together for an atomic type change.
Titles stay separate; `-d` cannot replace named answers. Field values are literal
text, including newlines, `@` and further `=` signs. `trk show` uses saved labels
and order. Unrelated legacy edits preserve descriptions; a complete named-answer
edit explicitly converts a legacy issue in schema-2 mode.

`--blocked-by ID` and `--blocks ID` add blocker edges at creation. `--blocker-mode all|any` selects the new issue's incoming policy (default `all`); `trk edit <ID> --blocker-mode any --json` changes only that issue's policy. Existing issues migrate to `all`; abandoned blockers that previously counted may make open issues no longer ready.

Difficulty is an optional authored estimate, independent of urgency: use
`--difficulty small|standard|hard` on create or edit, and `trk edit <ID>
--clear-difficulty --json` to remove it. Omission leaves it unset on create and
unchanged on edit. Set it only when justified; never infer or default to
`standard`. JSON uses null for absence; create and set events retain actor
attribution. Difficulty does not change ready ordering or authority. In schema-2
projects it selects launch compute through project/composition bindings; both
standard compositions use small → light, standard → normal, hard → deep,
unset → normal without storing an estimate. Legacy launch behavior is unchanged.
Later issue/config edits affect later runs, never retune an existing session.

Standard schema-2 compositions activate `change` (default), `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven use implementer/repository-change; research and
plan use researcher/planner with notes delivery; ops uses operator/service-operation;
trk_config uses its scoped project-configuration workflow. Only repository changes
receive landing recipes. Review/reviewer are public exports, not active routes.
Local landing verifies the combined result before merging; empty `[run] verify`
skips verification, not merging. GitHub landing waits on a PR without granting
authority to merge. Non-branch workflows receive neither recipe.

Schema-2 types come from the active composition/catalog, not directory discovery.
Inspect required text fields with `trk fields` as above. Legacy configs
instead discover `types/*.toml` from project then user by whole filename.
User-only legacy types need no local copy, including with `--minimal`.
Removing a definition does not prevent historical reads.

## Epics

Epics are optional, curated themes, not an automatic grouping for every issue.
Before creating an issue, run `trk epic list --json` and read the active names and
descriptions. Assign `--epic NAME` only when an existing epic genuinely fits;
omit it when none fits. Never invent an epic to file an issue. Epic creation is
rare: use `trk epic create` only when the user explicitly requests a new epic.

```bash
trk epic list --json                         # active epics, descriptions and issue counts
trk create "Add claim leases" --epic reliability --json --type change --field scope="Expire crashed agents' claims." --field acceptance_criteria="Live leases remain claimed."
trk edit <ID> --epic reliability --json     # assign an existing active epic
trk edit <ID> --clear-epic --json           # remove membership
trk epic list --all --json                   # also show archived epics
trk epic create reliability -d "Service reliability work" --json  # only on user request
trk epic rename reliability resilience --json
trk epic archive resilience --json         # keep existing members; reject new assignments
```

Unknown or archived assignments return `invalid_field`, active names in
`error.allowed`, and a hint to choose an existing epic or omit it. `trk show`
exposes membership. `trk create --epic NAME` assigns an existing epic. Session briefings include membership and the active epic menu, also
available as `issue.epic` and `epics` in prompt template context.

## Work an issue yourself

```bash
trk claim <ID> --json                     # open → claimed; requires a satisfied blocker mode
trk note <ID> --json "Found the cause: …"
trk edit <ID> --json -p P0 -t "New title"
trk close <ID> --json -m "Merged in 9f2c1e0"            # reason defaults to done
trk close <ID> --json --abandoned -m "Not needed after all"
trk release <ID> --json -m "Blocked on the API change"  # give it back
```

Notes are the issue's memory. When you close, say what was done; when you give an issue back, say what is left.

## Waiting

Use `wait` instead of `close` when your part is finished but the issue is not done until something else happens. It ends your claim.

```bash
# Done once the PR is merged; wake for conflicts or failed head-commit CI.
# gh's built-in jq filter reads the head commit's check runs and statuses.
# Retry transport failures up to three attempts, two seconds apart; other errors fail now.
pr_condition=$(cat <<'CONDITION'
error_file=$(mktemp) || exit 1
trap 'rm -f "$error_file"' 0
attempt=1
while :; do
  if result=$(gh pr view 12 --json state,baseRefName,mergeable,headRefOid,statusCheckRollup --jq '
  if .state == "MERGED" then "merged"
  elif .state == "CLOSED" then "PR closed without merging"
  elif .mergeable == "CONFLICTING" then "PR conflicts with base branch \(.baseRefName)"
  else
    .headRefOid as $head |
    [.statusCheckRollup[]? |
      select(
        (.__typename == "CheckRun" and .status == "COMPLETED" and
          (.conclusion | IN("FAILURE", "TIMED_OUT", "CANCELLED", "ACTION_REQUIRED", "STARTUP_FAILURE", "STALE"))) or
        (.__typename == "StatusContext" and (.state | IN("FAILURE", "ERROR")))
      ) |
      "\(.name // .context): \(.conclusion // .state) \(.detailsUrl // .targetUrl // "")"
    ] |
    if length > 0 then "CI failed on head \($head):\n" + join("\n")
    else "waiting" end
  end
  ' 2>"$error_file"); then
    break
  fi
  case "$(cat "$error_file")" in
    *"error connecting to "*|*"i/o timeout"*|*"TLS handshake timeout"*|*"connection refused"*|*"connection reset by peer"*)
      if [ "$attempt" -lt 3 ]; then
        attempt=$((attempt + 1))
        sleep 2
        continue
      fi
      ;;
  esac
  printf "%s\n" "could not read PR status" >&2
  cat "$error_file" >&2
  exit 1
done
case "$result" in
  merged) exit 0 ;;
  waiting) exit 75 ;;
  *) printf "%s\n" "$result"; exit 1 ;;
esac
CONDITION
)
trk wait <ID> --json -r "PR 12 merged" --every 10m -c "$pr_condition"

# Merge your branch only after verifying the merged result in the issue worktree.
local_condition=$(cat <<'CONDITION'
cd "$TRK_WORKTREE" || exit 1
git merge --no-edit "$TRK_BASE" || { git merge --abort 2>/dev/null; exit 1; }
if [ -n "$TRK_VERIFY" ]; then
  sh -c "$TRK_VERIFY" || exit 1
fi
cd "$TRK_REPO" || exit 1
[ "$(git branch --show-current)" = "$TRK_BASE" ] || exit 1
git merge --ff-only "$TRK_BRANCH" || exit 1
CONDITION
)
trk wait <ID> --json -r "verify and merge into base branch" --condition "$local_condition"

# Waiting on a person: no condition.
trk wait <ID> --json -r "Which store: SQLite or Dolt?"
```

When a passing condition is only a prerequisite for more work, use per-wait
`--on-pass wake`, for example:

```bash
trk wait <ID> --json -r "PR merged; publish the release afterward" -c "$pr_condition" --on-pass wake
```

The default is `--on-pass close`; `wake` requires a condition. A successful wake
restores the same eligible live session's claim and fresh lease before delivery.
Finish the pending reason's work and explicitly close afterward. This does not
consume `[queue] max_wakes` or change `wake_count`, even with a zero failure-wake
budget. One successful pass-wake is allowed per original session across all gates.
A second request is refused unless a human explicitly grants one further wake with
`trk resume <ID> --allow-pass-wake --message "instructions" --json`.
Ordinary human resume and chat-report resume do not replenish it. Agents must never
invoke this human authorization path. Unavailable restoration, failed delivery, or
expiry of the restored claim's lease opens the issue with a note that the condition
passed but the wait reason remains pending. This blocker does not count until closed as done.
Default direct-close passes retain best-effort informational notification.

The standard prerequisite `timer` gate resumes pending work at one durable deadline:
`trk wait <ID> --gate timer --param 'after="20m"' --reason "inspect after cooldown" --json`.
Alternatively supply `--param 'at="2026-12-06T14:00:00Z"'`; exactly one is required.
It rejects invalid/ambiguous time, `--every` and `--on-pass close`. Relative time
binds once; early forced checks stay pending and overdue checks resume after
downtime. It does not complete work or replace the selected landing gate.

The condition is a shell command that `trk queue run` runs later, unattended, with `sh -c` in the recorded worktree root. Without a recorded worktree it falls back to the primary checkout root, or the project root outside Git. This is not necessarily the launch cwd: a worktreeless session at `repo/services/api` has conditions run at `repo`.

| Exit | Meaning | Result |
| --- | --- | --- |
| 0 | pass (PR merged) | closes as done by default; `--on-pass wake` continues the same eligible session for pending work, or reopens with a passed-condition/pending-work note |
| 75 | retry (CI pending, awaiting review, unresolved threads, approved but not merged, unknown mergeability) | remains waiting; condition runs again after `--every` (default 5m) |
| anything else, or a timeout | error (base-branch conflict, failed head-commit CI, closed without merging, or query/authentication failure) | wake the original live session, otherwise reopen; keep the output in a note |

The PR states describe the example, not built-in PR handling. By default the agent opens the PR and waits; trk closes the issue when it merges. The agent fixes reported base-branch conflicts and failed head-commit CI unattended. Review threads and merging belong to the human unless they ask the agent to handle them. The condition names the conflicting base or prints failed jobs and their URLs.

The PR example tries each status lookup at most three times, two seconds apart,
for connection failures and dial, TLS handshake, or read timeouts. Exhausted
transport retries fail with `could not read PR status` and the actual error;
authentication, permission, and other query errors fail immediately. Retries are
bounded within a condition run; they do not turn an indefinite outage into exit 75.

It may do the remaining work or only look. It may run more than once, so it must be safe to repeat, non-interactive and non-blocking (no `--watch`). Let real failures exit non-zero on their own; do not turn them into 75. It sees `TRK_ISSUE`, `TRK_WORKTREE` (the condition cwd, even without a Git worktree), `TRK_BRANCH`, `TRK_BASE` (the resolved base branch) and `TRK_VERIFY` (`[run] verify`, default empty). `TRK_REPO` is the primary checkout root and is unset outside Git. Use quoted `"$TRK_BASE"` in landing conditions rather than assuming a branch name.

`[run] verify` is an opaque shell command in `.trk/config.toml`, also exposed to prompt templates as `{{ verify }}`. The local recipe merges the current base into the issue worktree, aborts conflicts, runs the command there if nonempty, then fast-forwards the guarded primary checkout. Verification failure, including exit 75, fails the condition rather than retrying. Empty verification skips only the command. This local landing recipe applies only when the issue type uses an issue worktree and branch; a type opting out has no issue branch to merge or test. Include dependency setup in the command if needed, for example `verify = "npm ci && npm test"`. The whole condition shares `[queue] timeout` (default 10m) and holds the serialized queue: use a fast subset or raise the timeout for slow suites. The PR recipe is unchanged.

A failed condition restores the original claim with a fresh lease if its nonblank terminal is confirmed live on its known local claim host, `[launcher] send` is configured, and its wake count is below `[queue] max_wakes` (default `5`, also when omitted; `0` disables waking). Each restoration increments the persistent count, even if delivery fails. Entering or updating `wait` preserves it; a fresh explicit claim, including `--force`, resets it to zero, but an idempotent claim by the current claimant does not. The prompt includes `wake N of M` and the output to fix the failure and end again, normally with `wait`. At the cap, the issue reopens with a note saying `wake cap of M reached` and retaining the output. A gone or unknown session or failed send also leaves it open. trk only interprets exit codes, never PRs or CI.

Before acting on any wake or resume, including a delayed message, inspect
`trk whoami --json` and `trk show <ID> --with runs,claims --json` in the actual
execution path. Verify that the exact restored claim and authority generation
are still current for this original actor/run; delivery alone is not authority.
If the claim ended, expired or was replaced, stop assigned work and report it:
do not reclaim/release the replacement or use stale instructions to write files.
On each valid failure wake, fix only what the condition reported and end the new
turn, normally with the same `wait`. If the same failure keeps returning, `release`
your verified current claim with the evidence instead of repeating indefinitely.
While waiting, the session can still add notes and receive requests from the human.

While claimed or waiting with a nonzero count, issue JSON includes top-level `wake_count` and pretty `trk show` displays a `wakes` line. Otherwise the count is omitted.

Without a condition, the issue waits until a human closes it if nothing remains, reopens it for a new session, authorizes CLI resume, or replies in the same waiting session's chat and that agent successfully reports the reply through `trk resume <ID> --chat-reply --message "verbatim human reply"` when chat resume is enabled (the default). The conditionless `trk wait` result includes the exact `trk resume <ID> --message "<your decision>"` command with the real issue id. When `[wait] chat_resume = false`, say plainly that a chat reply alone will not continue the work, and end your chat question with that exact command. If the human replies only in chat while chat resume is disabled, repeat the command rather than only recording a note. Running `trk wait` on an issue that is already waiting replaces its condition, interval and reason.

### Human-authorized resume

Have the human run `trk resume <ID> --message "Use SQLite; continue implementation" --json` to resume the original live waiting session, whether or not it has a condition. The message is required and must not be empty after trimming. Do not autonomously use CLI resume for yourself or another session, impersonate a human, or change actor settings to bypass `not_permitted`; ask the human to authorize this path. The separate conditionless CLI chat-report path is described below.

Resume requires the original local session to remain available. Native Rex
uses its pinned endpoint/block; legacy launchers require their pinned `send`.
It restores the original actor and session with a fresh claim and lease, never a
replacement, preserving `wake_count` and the automatic wake budget.
Success reports `delivered: true`, meaning launcher delivery only, not harness
acknowledgement or completion. Historical pi-host sessions cannot resume through
the removed runtime and never fall back to terminal input.
`trk inbox ID --json` inspects retained historical message state and provenance;
queued, acknowledged and completed remain distinct historical facts.

An empty message is `bad_args`; an agent actor is `not_permitted`. `invalid_state` for an in-flight condition means retry after it finishes, never delete the queue lock. A gone or unknown terminal/session (including a remote or unknown host), missing terminal or missing send configuration is also `invalid_state`: ask the human to run `trk reopen <ID> -m "Restart with the decision" --json`, then `trk run <ID> --json`. A failed send after restoration returns nonzero `internal`, ends only that exact restored claim and opens the issue, and records a failure note without overriding later session actions; inspect `trk show <ID> --json` before recovery.

### Conditionless chat resume

By default (`[wait] chat_resume = true`, also when omitted), the original waiting
agent can use `trk resume <ID> --chat-reply --message "verbatim human reply"` to report an actual unmarked human reply received in its
chat, verbatim, and continue only after success. This is an agent-attributed report,
**not human authorization**. The issue
must still be waiting with no condition or active claim, and the latest waiting claim
must belong to that same agent. The command restores its claim and lease without
terminal liveness checks or delivery, preserving `wake_count`. Set
`[wait] chat_resume = false` to require human CLI resume instead.

Notes, tool results, condition output and agent-generated text are not human chat
replies. Neither is terminal text wrapped in
`[trk-delivery source=<source> actor=<actor>]` and `[/trk-delivery]`, including
`trk-send`, `check-wake`, `human-resume`, `check-notification` and briefing deliveries,
even if they quote a human. Never manufacture a reply or use `trk send` to bypass
the boundary. Condition waits always refuse CLI chat resume: request human
`trk resume` instead, preserving the `[queue] max_wakes` defense.

## Run the waiting queue

```bash
trk queue run --json              # run the conditions that are due, one at a time
trk queue run <ID> --json         # run one issue's condition now
trk queue run --all --json        # run every condition, due or not
trk queue run --dry-run --json    # preview conditions and eligible cleanup without changing anything
trk queue run --no-gc --json      # run conditions without automatic cleanup
```

Each normal result distinguishes condition success from issue completion:

| Result | Outcome |
| --- | --- |
| `passed` | Condition passed; issue closed as done. |
| `pass_woken` | Condition passed; original session's claim restored and wake delivered. Issue remains claimed for pending work, not closed. |
| `pass_reopened` | Condition passed, but wake restoration or delivery was unavailable; issue reopened with the pending wait reason in a note. Work remains. |
| `retry` | Issue remains waiting. |
| `woken` | Condition failed; original session's claim restored and repair prompt delivered. |
| `failed` | Condition failed; issue reopened, including when wake delivery failed. |
| `skipped` | Issue changed during the condition or wake delivery. |

Both `woken` and `failed` include output. Only one `trk queue run` runs at a time (`"busy": true` means another is running), so conditions that merge never race.

Humans can use `trk queue start [--pause DURATION] [--no-gc]` (default pause `30s`)
to enable the queue and launch a supervised detached watcher, or adopt an existing
local supervisor or watcher (manual adoption adds no supervision). It executes
conditions in the background and normally returns after watcher registration,
but can succeed with only a live supervisor during startup or retry; it needs no
spare terminal. `trk queue stop` disables intent, cancels retries and stops verified
local watchers, retaining the shared project supervisor while workers are enabled.
It reports remote runners rather than signaling remote PIDs. Start/stop are human-only:
agents must not call them or impersonate
humans. Concurrent lifecycle operations serialize until the operation returns,
including supervisor-only startup. Foreground `trk queue run --watch` remains
available, but do not start it yourself since it never returns.

Agents may inspect `trk queue status --json`: `enabled`, `set_by`, `set_at`
describe persisted intent; `status` and nullable `runner` and `supervisor` describe
observed liveness, with `log_path` and durable nullable `last_failure` for diagnostics.
States are `running` (enabled/idle), `working` (live runner owns the condition pass),
`restarting` (enabled/live supervisor/no runner), `stopped` (disabled/no runner),
`down` (enabled/no runner or supervisor) and `unmanaged` (disabled/idle runner).
Detached child failures restart after 10s, doubling to a 5m cap; 5m stable running
resets the streak. Stop or disable cancels retries without recording a failure.
Failure fields are `at`, `message`, nullable `exit`/`signal`, `consecutive_failures`
and nullable `next_retry_at`; history survives replacement and stop, while the
retry timestamp clears. Supervisor identity is `pid`, `host`, `started_at`,
`heartbeat_at`; start's nullable `pid` is the child, with a separate nullable
`supervisor_pid`. `pid: null` with a non-null `supervisor_pid` means supervisor-only
startup or retry, not a ready runner or failed start. Re-read `queue status --json`
for a non-null `runner`; `restarting` means no runner, and
`last_failure.next_retry_at` identifies a pending retry. Due conditions remain
stalled with no ETA until a runner is live; a live runner does not mean conditions
have finished.
There is no automatic recovery after reboot or supervisor loss; ask a human to start
an enabled-down queue again.

A manual watcher started while disabled stays unmanaged until it observes enabled
intent; after that it exits at a disabled boundary, including idle polling.
Remote managed watchers likewise stop at a disabled boundary. Re-exec retains
runner identity and log redirection. `trk queue log [-n N|--lines N] [-f|--follow]`
shows the last 20 lines by default; following is long-running. `.trk/queue.log`
is truncated in place above 1 MiB at start, watch-pass boundaries, idle polls and
heartbeats, not a hard per-write cap. Log/control files are Git-excluded runtime state.

Non-ID passes also clean up all eligible closed-as-done issues, including manual closes,
under the same queue lock and safety rules as `trk gc`. Abandoned issues are excluded.
`[queue] gc = true` and `gc_grace = "1h"` default even when omitted; the grace is a minimum
age since closure, not a cleanup deadline. `--no-gc` disables cleanup for the whole
invocation, including watch; explicit-ID conditions never clean up resources. Dry runs only preview:
no conditions run, resources are not removed and cleanup notes are not written.
Cleanup errors are advisory and never change condition outcomes or exit status.
Optional `data.gc` contains `dry_run`, manual-GC-shaped `issues`, and optional `errors`
strings; it is absent when there are no eligible issues or errors. Pretty output
adds one line per issue with removals (planned removals for dry runs); skips and their
reasons are shown once per issue per run, not on every watch pass.

## Blockers

```bash
trk dep add <BLOCKER> --blocks <BLOCKED> --json    # add an incoming blocker; readiness follows BLOCKED's all/any mode
trk dep remove <BLOCKER> --blocks <BLOCKED> --json
```

## Links

```bash
trk link <ID> https://example.com/org/repo/pull/12 -l "PR #12" --json   # shown on the dashboard row; same URL again changes the label
trk unlink <ID> https://example.com/org/repo/pull/12 --json
```

A link points at what the work produced. trk only stores and shows it.

## Agent sessions

```bash
trk run --json                            # start the first ready issue
trk run --query 'type=bug priority<=P1' --json # start one matching ready issue
trk run --query '@backend' --dry-run --json   # preview a saved view's first ready match
trk run --limit 3 --json                    # start up to three ready sessions once
trk run --query 'type=bug priority in (P0,P1)' --limit 3 --dry-run --json # preview the ordered batch
trk worker tick backend --json             # fill a named project's free worker slots once
trk worker tick backend --dry-run --json   # read-only selection and occupied-slot diagnostics
trk worker list --json                    # fleet capacity, selection and independent waiting-queue health
trk worker status backend --json          # owned issues/states, dispatch history and recovery guidance
trk run <ID> --dry-run --json             # preview: agent, harness, worktree, briefing
trk run <ID> --json                       # claim and start the agent in its own terminal
trk agent preview implementer --issue <ID> --json # rendered instructions and briefing
trk sessions --json                           # active/waiting sessions: terminal/session liveness
trk send <ID> "Wrap up and finish" --json # native Rex/legacy terminal delivery
trk inbox <ID> --json                    # inspect retained historical inbox records
trk reap --json                           # release active claims whose local terminal is confirmed gone
```

Only ready issues can be run. A session ends its claim by closing, waiting or releasing; a failed condition wakes its original live session, otherwise reopens the issue with notes telling the next session why. Do not run `trk attach`: it takes over the terminal interactively, so suggest it to the user instead.

The waiting session is the actor of the latest claim ended with reason `waiting`.
Waiting ends the claim, not the terminal; restore it through eligible resume or wake
before continuing assigned work. Related issue maintenance remains available via
the CLI with agent attribution. Native Rex and legacy `send` and `attach`
use the waiting terminal when no active claim exists. Historical pi-host delivery
never falls back to terminal input. `trk send` text cannot authorize chat resume.
`sessions` marks waiting leases as historical and `reap` skips them.

Session liveness requires a known claim host matching this machine and a nonblank terminal. Herdr discovers exact terminals. Other named profiles can configure optional `exists` argv using `{name}`, for example `exists = ["tmux", "has-session", "-t", "{name}"]`: exit 0 means live, nonzero means gone, and command errors or a missing/empty operation mean unknown. Unknown sessions are not automatically woken, CLI-resumed or reaped; failed conditions reopen instead. Automatic wakes and CLI resume require the claim's named profile and its `send`; CLI chat resume performs neither liveness probing nor delivery.
For unknown liveness or a missing profile, inspect the retained attempt and repair
only its independently verified original profile/endpoint. Do not borrow another
profile's operations, guess a launcher from the address, or treat unknown as gone.
Preserve work and reconcile uncertain resources before asking the human to use
the normal reopen/relaunch path; do not create a duplicate or remove unrelated
resources. Inspect history with `trk show <ID> --with runs,claims --json`,
`trk log` or `trk inbox` without requiring the old launcher to be online.

Session liveness comes from the recorded terminal. `trk reap` leaves unknown
sessions alone. Terminal liveness does not prevent normal claim lease expiry;
use `trk renew <ID> --json` when a long-running task needs its lease extended.

Managed sessions renew automatically. After confirmed lease expiry, the same live
supervisor attempts recovery on its next renewal tick, without an agent command,
token or human approval. It retains the original assigned run, actor, routing and
wake count with a fresh lease and authority generation; it starts no replacement.
The issue must be open and ready, its latest claim expired for that run, with no
current owner, revocation or replacement, and available original worker capacity
if worker-owned.

Recovery uses the immutable supervisor process binding recorded at launch:
host, PID and kernel birth identity. Actor labels, paths, run IDs and another live
terminal cannot replace that evidence. Unsupported inspection and old sessions
without evidence refuse. Keep inherited `TRK_RUN_ID` and your actor intact; the
normal managed environment follows the current generation, while an explicitly
pinned stale generation refuses.

The supervisor reports transient database failures and retries; an inconclusive
probe is not proof of ownership loss. Proven replacement or revocation is surfaced.
Waiting, resume and wake remain normal session transitions, not ownership loss or
expiry recovery. Ordinary `claim` and `renew` rules are unchanged. Never use `claim`
or `--force` to reclaim a launched identity. If recovery cannot restore ownership,
follow the reported hint and ask a human to inspect before launching a replacement.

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
For limits above one, JSON has ordered `results` with `issue`, `status`
(`preview`, `prepared`, `started`, `failed`), and launch `data` or `error`.
Any failure returns nonzero using the first failure's exit code and includes every
outcome in `error.results`; pretty output also lists issue IDs and outcomes.
Limit one retains the single-session output.

Named workers are project-only `[workers.NAME]` tables with `query = "..."` and
positive integer `slots`. Queries use the same ready filters and saved views as
`trk run --query`. Configuration alone starts nothing; `trk worker tick NAME`
fills free slots once and never enables the waiting queue or a daemon. Empty or
full ticks succeed without starting work.

Humans may opt workers into supervision with `trk worker start NAME...` and disable
new admissions with `trk worker stop NAME...`; both are human-only and idempotent.
Agents must not invoke them or change identity to bypass that boundary.
`trk worker list --json` and `trk worker status NAME --json` share read-only worker
rows with `trk dashboard --json`: configured/paused/enabled intent, observed health,
query, occupied/total slots, owned issue states (including waiting), current selection,
last real dispatch, failures and next action. Waiting-queue intent and health are
reported separately; dry-run identifies selected IDs or full/no-match/zero-view-limit
without overwriting dispatch history. Removed definitions retain visible ownership.
One project supervisor visits enabled workers round-robin, admitting one each before second admissions.
Queue start never enables workers; worker start never enables waiting checks.
Worker stop preserves active sessions, checks and other workers. Queue stop
preserves enabled workers but stops automatic conditions. Slow conditions do not
block dispatch, and full worker slots do not block checks or eligible wakes.
Worker failures back off from 10s to a 5m cap, independently; diagnostics and retry
timing survive restart. After supervisor loss, ask a human to start again.

Humans can define and start one worker with
`trk worker start NAME --query QUERY --slots N`. Both flags are required together;
the validated definition persists in project config for subsequent commands.
Identical starts are idempotent; different definitions under the same name fail
without replacement. This remains human-only; agents must not invoke it.

Capacity follows durable worker attempts, including waiting sessions and their
same-session wakes. Manual launches do not count; changing an owned issue so it
no longer matches does not free its slot. Closing, releasing, session exit or
normal started-claim expiry ends ownership. Waiting alone does not.

`--dry-run` reads selection and occupancy without preparing launches, migrating
the database, expiring claims or recovering reservations. A real tick recovers
never-launched reservations only after proving the local preparing process is
gone. Unconfirmed external launches retain their slot and claim across lease
expiry; `trk reap` skips pending launches. Follow the tick's diagnostic: inspect
the launcher before releasing ownership, never retry an uncertain launch blindly.

`trk run` selects the first available launcher in configured `[launcher] use` order;
`--foreground` instead uses the current terminal. The issue type's `worktree` setting
defaults to `true`; `--agent` does not change it. Inside Git, `true` creates or reuses
the issue branch/worktree and launches at the project's relative path within it.
Outside Git, `true` launches in `.trk/sessions/<uuid>` without a branch or Git worktree.
With `false`, launch cwd is the primary project root. Only actual Git worktrees are
recorded in claims; launch cwd and condition cwd can differ as described under Waiting.
Agent preview without `--json` summarizes tool names, required arguments and descriptions,
not their full input schemas.

`trk run --agent NAME` overrides the agent for that run only, retaining the issue type's
optional guidance. In legacy mode, types define inline TOML `guidance` as a
MiniJinja string, including `{% include "prompts/_bug.md.j2" %}`.
The rendered snippet is appended automatically under `## Type guidance`; omitting
guidance leaves existing prompt output unchanged. Legacy types, agents and prompts
resolve by whole filename, project then user; includes follow that order.
Schema-2 resources instead resolve through the explicit catalog, and imported
templates remain bundle-local. Project files are shared by all its worktrees.

Inspect rendered guidance and source provenance with `trk agent preview <agent> --issue ID`
or `trk run ID --dry-run --json`. Sources identify inline guidance as
`types/<name>.toml#guidance` and include referenced templates. `trk agent check`
validates every routed type with a sample issue as well as the representative agent
context, so invalid guidance or missing includes are reported before launch.

## Clean up closed issues

```bash
trk gc --dry-run --json                   # preview closed-as-done resources
trk gc <ID> --json                        # collect one closed issue's resources
trk gc --older-than 7d --abandoned --json # also include abandoned issues older than a week
```

Closing retains terminals, session directories, worktrees and branches until manual or eligible
automatic cleanup. Only closed-as-done issues are eligible by default; manual `--abandoned`
also includes abandoned issues. Open, claimed and waiting issues are never collected.
GC considers all historical claims but only local-host resources. It snapshots, revalidates
and reserves targets in short DB transactions; Git and launcher commands run outside them.
Reopened or reclaimed targets are skipped; reopening during removal requires a retry.
Skipped resources keep the issue eligible for later cleanup. Explicit `trk gc ID` re-inspects
even completed issues; automatic cleanup skips completed issues.

Sessions use each claim's pinned launcher. Herdr matches exact terminals, never titles.
Dedicated-space cleanup protects the caller's current space and other issues' active/waiting
sessions. In shared project spaces GC removes only the recorded owned pane, preserving the
dashboard, project space, other tabs and user splits. Uncertain ownership and the last pane
of the last native tab are skipped. Missing launcher profiles are normally skipped.
`--legacy-hc` requires explicit issue IDs and independently verified hc provenance; terminal
spelling, aliases and today's launcher defaults are not evidence. Preview recovery with
`trk gc <ID> --legacy-hc --dry-run --json`; never bypass skipped safety checks.

GC also collects `.trk/sessions/<uuid>/` for historical local agent claims without a terminal
or worktree. UUID ownership is required; symlinked directories, paths escaping `.trk/sessions/`
and directories containing the current working directory are skipped. Internal symlinks are
removed without following targets. Herdr ownership files are retained while terminal cleanup
is skipped. Profile-specific files outside the session directory are not collected.
Existing worktrees must be below the configured directory, never the primary or current
checkout. Git removals are not forced; only the issue-ID branch is deleted with `-d` after
its recorded issue worktrees are removed or absent. A primary-checkout cwd establishes
neither worktree nor branch ownership.

Read each issue's `session`, `session_dir`, `worktree` and `branch` status and reason;
nonempty `items` identify individual terminals or paths and are otherwise omitted.
`removed`, `absent` and `skipped` are resource outcomes, not lifecycle changes.
With `--dry-run`, `data.dry_run` is true and `removed` with a `would remove ...` reason means
planned, not deleted. Dry runs write no notes, reserve no targets and record no completion.
Real removals append caller-attributed notes; already-absent resources normally add none.
The first successful legacy-hc recovery also writes a claim-bound receipt for proven absence;
later GC rechecks hc rather than trusting that receipt as continued absence.
See the reference for the output shape and recovery safeguards.

## More

See [references/reference.md](references/reference.md) for the query language, selected commands, and the error codes. Use `trk --help` for the complete command inventory and `trk <command> --help` for its options and subcommands.
