## Agent sessions

```sh
trk run                          # start the highest-priority ready issue
trk run orch-4kq                 # claim as agent:<harness>:<uuid>, launch through the configured available launcher
trk sessions                         # active and waiting sessions: terminal/session and separate MCP liveness
trk dashboard                    # live full-screen overview of all of this; ? lists the keys
trk attach orch-4kq              # take over the terminal
trk send orch-4kq "Wrap up and finish"                # typed into the session
trk reap                         # reap active claims whose local terminal is confirmed gone, with a note
trk run orch-4kq --dry-run       # print the launch spec; claims nothing
trk run orch-4kq --model provider/model --dry-run      # one-run model override and resolved argv
trk agent preview implementer --issue orch-4kq --json # instructions, briefing, full tools[].input_schema
```

Without `--json`, agent preview shows tool names, required arguments and descriptions,
not the full input schemas.

An issue can carry **links** to what its work produced: a pull request, a preview, a document.
A session adds one with its `link` tool (the seed PR landing recipe asks for `PR #<number>`), and
you can with `trk link orch-4kq https://… -l "PR #12"`; `trk unlink` removes it. trk only stores
and shows them: the first link appears on the issue's row in the dashboard, where `l` opens it
in the browser, and the details list them all. In Herdr the links are clickable.

The terminal dashboard keeps **Needs you**, **In flight**, **Waiting**, **Ready**, and
**Blocked** as its top-level groups. Press **`E`** (uppercase; `e` edits) to toggle
epic grouping inside every state group. Grouping starts off for each dashboard session;
flat rows show dim epic tags, truncated or dropped before the title, link, or status
loses space on narrow terminals.

With grouping on, dim epic sub-headers show each epic's name and issue count in that
state group. Issues retain the fixed priority (P0 first), oldest creation time, then
ID order; there is no selectable sort in the TUI. Buckets rank by their top issue's
priority, then creation time, with epic-name ties. **No epic** is always last.
An entirely unassigned state group stays flat, without a **No epic** sub-header.
Epic sub-headers are not foldable or selectable: `j`/`k` and `g`/`G` navigate issues
in displayed order. Toggling grouping keeps the selected issue and its details.
The `blocked by` hint names a blocker's epic when different from the blocked issue's,
including **No epic** for an unassigned blocker. `?` and the footer show the toggle.

The header shows the queue's **running**, **working**, **stopped**, **down**,
**unmanaged**, or **restarting** status, plus recorded failures and restart backoff.
Press **`S`** to start the queue, **`X`** to stop it (confirmation required), or
**`L`** to follow `trk queue log -f`. Start and stop run in the background; errors
appear in the footer. These controls work even with no issue selected. Stopping
disables automatic restarts; starting enables the queue, including session-requested
merges. The log temporarily takes over the terminal: Ctrl-C, then Enter returns to
the dashboard. See [Waiting and the queue](waiting-and-queue.md) for lifecycle details.

In the dashboard, select a waiting / needs-you issue and press `v` to **Resume** the
original session, including when it has no condition. Enter a nonempty resume message
(for example, `SSH unlocked; continue`) and press Enter; Esc cancels without changes.
Resume runs in the background; success confirms claim restoration and instruction delivery,
not completion by the agent. The row refreshes from the database on success or error.
`s` **Send** delivers text only and never restores a claim; `x` **Close** and `o` **Reopen**
remain separate actions. `?` lists the keys. If Resume fails, inspect the error and current
state; restore session access and retry, or reopen and run a replacement as described above.

Omitting the ID selects the first ready issue, ordered by priority (P0–P3), then oldest
creation time, then ID, matching `trk ready`. If there are no ready issues, the command
returns an error without launching a session. `trk run --dry-run` previews the selection.

The agent for a run is `--agent` (a one-off override), else the issue type's `agent` mapping.
The seed types are `change` (default) and `bug` → `implementer`, `research` →
`researcher`, `ops` → `operator`, and `trk_config` → its dedicated `trk_config` agent
for [project configuration changes](configuration.md#type-guidance).
Use `trk create ... --type ops`, `trk edit <ID> --type research`, and `trk list 'type=ops'`.
Each `types/<name>.toml`, discovered project-first then user by filename, may set
`worktree = true` (the default when omitted) or `worktree = false`.
This is a type-only setting, not an agent or harness setting;
`--agent` does not override it. The `change` and `bug` seeds set it to `true`,
while research, ops and trk_config set it to `false`. Inside Git, `true` creates or reuses
`.trk/worktrees/<ID>` on a branch named after the issue. New issue branches start at
the resolved `[run] base`; existing issue branches are reused, so a later session
on the same issue finds the earlier work. The worktree contains the whole repository;
the session starts at the project's relative path inside it (for example,
`<worktree>/services/api` for a project at `repo/services/api`). Claims record the
worktree root, not that nested launch directory.

Outside Git, `worktree = true` instead starts in `.trk/sessions/<uuid>` and creates
neither a branch nor a Git worktree; the claim has no worktree path.
With `false`, the session runs in the primary project root, creates neither branch
nor worktree, and records no worktree path in its claim.
`trk show --json` routing and `trk run --dry-run --json` expose the resolved `worktree`
boolean; `true` expresses the type's setting, not a guarantee of a Git worktree.

Condition cwd is separate from launch cwd: it uses the recorded worktree root,
falling back to the primary checkout root when no worktree is recorded, or the
project root outside Git. Thus a worktreeless session in `repo/services/api` launches
there, but its condition runs at `repo`. `TRK_WORKTREE` is the condition cwd;
`TRK_REPO` is the primary checkout root and is unset outside Git.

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
approval does not use trk `wait`. Repository code/config fixes are filed as
follow-up `change` issues instead of edited. The operator closes with the outcome
and evidence; its instructions include shared tracker rules but no landing recipe.

The harness is `--harness`, else the first installed harness the agent prefers (see Configuration).
The seed config prefers `omp` running `openai-codex/gpt-6-luna`.
Model precedence is `--model`, then the agent's model for the selected harness, then
the profile's `model`. With none set, the harness chooses its own default.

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

The MCP server (`trk mcp --issue … --actor … --agent …`, started by the harness) serves exactly one
issue with eight tools: `get_task`, `add_note`, `link`, `report_followup`, `release`, `close`,
`wait` and `resume`.
It renews the claim's lease while it runs. The briefing carries the issue's description and every
note, which is how an issue that came back from a failed condition explains itself.
The built-in briefing also shows the issue's epic membership and a menu of active
epic names and descriptions. Prompt templates receive `issue.epic` (name or null)
and `epics` (the active epic objects), including when rendered through
`trk agent preview` or `trk run --dry-run`. Follow-ups may select an existing epic
only when its description fits; omit the assignment otherwise. The MCP schema
advertises the active choices, but exposes no epic-management tools.

Leaving an issue waiting ends its claim, not its terminal. While the issue stays
waiting, the actor of its latest claim ended with storage reason `waiting` can still call
`add_note`, `link` and `report_followup`.
It cannot call `wait`, `close` or `release` again without a claim. `trk send` and
`trk attach` use that waiting session's terminal when there is no active claim; an
active claim always takes precedence, even if it has no terminal. `trk sessions` marks
waiting sessions with `state: "waiting"` (their displayed lease is historical), and
`trk reap` skips them. Closing, reopening or claiming the issue for a replacement ends
the old session's access.
For a conditionless wait with `[wait] chat_resume` enabled (default), that same session
may report an actual unmarked human reply through MCP `resume` to restore its
claim and continue. This is agent-reported resume, not human CLI authorization.
Condition waits and disabled chat resume require the human CLI path instead.

Session liveness comes from the recorded terminal, not the MCP process. A recorded
launcher profile, a known claim host matching this machine and a nonblank terminal
are required; otherwise liveness is unknown. Unnamed historical or non-launcher claims
cannot use launcher-based attach, send, CLI resume or automatic wakes;
trk never assigns them today's launcher. The Herdr driver discovers exact terminals;
other profiles use optional `exists` argv: exit 0 means live, a nonzero exit means gone,
and command errors or a
missing/empty operation mean unknown. Unknown sessions are neither automatically
woken nor CLI-resumed or reaped; a failed condition instead reopens. Wakes and CLI
resume require the pinned profile's `send`. MCP chat resume does not probe terminal liveness.

`[launcher] send_delay` waits before the initial briefing (default 5 seconds).
All sends—briefings, `trk send`, resume, and condition wakes/notifications—use
`send_retries` total attempts (default 10; `0` means one attempt), with
`send_retry_delay` seconds between failed attempts (default 3).
Every delivery is wrapped in `[trk-delivery source=<source> actor=<actor>]`
and `[/trk-delivery]`; the actor is quoted and escaped. Such text never counts
as a human chat reply for MCP `resume`, even if a human invoked `trk send`.

`trk sessions` and the dashboard distinguish terminal/session liveness from MCP liveness.
A live terminal with a stopped MCP server is **dormant**, not a dead session; it can
receive a wake or human-authorized resume. Restart its MCP connection with the same
identity to use tools again. `trk reap` leaves dormant and unknown sessions alone.
Lease renewal stops while MCP is stopped, however: active claims can still expire
through the normal lease expiry processing. Terminal liveness does not prevent expiry.

After lease expiry or a human reopen, a continuing launched session must not use
`trk claim` to recover its claim. A fresh claim cannot establish the session's terminal association:
trk refuses reuse of an actor previously launched on that issue, including with
`--force` or supplied session metadata. Refusal leaves historical routing and the
wake budget unchanged. Ask a human to inspect `trk show <ID>` and start a tracked
replacement with `trk run <ID>` from their own shell once the issue is open.
The issue's existing branch and worktree are reused, but the replacement gets a new
session identity. Ordinary metadata-less CLI claims can still be reclaimed, and
new session identities can still claim. An already-active claim remains idempotent.
For an issue in the waiting state, prefer human `trk resume <ID> "instructions"` before
reopening: that path validates the original local session and preserves its routing
and automatic wake budget.

## Agent skill

`trk install` also installs a skill (from [`skills/trk/`](https://github.com/rodrigosetti/trk/blob/main/skills/trk/SKILL.md), embedded in the
binary) that teaches your interactive agent sessions to use the trk CLI at `.agents/skills/trk`.
Configure links for other harnesses explicitly. `trk whoami` reports whether the installed
copy matches the binary; run `trk install` again to refresh it.

Configure its locations in `.trk/config.toml`:

```toml
[skill]
path = ".agents/skills/trk"       # "" disables skill installation
links = [".claude/skills/trk"]    # [] disables symlink creation
```

Paths are relative to the project root (absolute paths also work). Any number of links
can point to the installed directory. Installation, git excludes, tracked-path warnings,
and `whoami` follow this section; a disabled skill reports `"disabled"` and adds no excludes
or warnings. Changing the section does not remove previously installed files, links, or excludes.
Install JSON reports symlinks in `skill.links` as `{path, linked}` entries.

Sessions started by `trk run` should reach trk only through their [MCP server](mcp.md). That is
why the skill is kept out of git with `.git/info/exclude`: the worktrees `trk run` creates do not
contain it, so those sessions do not see it. `trk install` and `trk run` warn when a repository
tracks the skill anyway; the omp profile also hides it with a per-session `--config` overlay
(`skills.ignoredSkills: [trk]`), and the skill itself tells an agent that has trk MCP tools to stop.

