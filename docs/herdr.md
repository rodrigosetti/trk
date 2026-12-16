# Herdr panel

The Herdr dashboard is deprecated. Prefer the [web dashboard](install-upgrade.md#try-the-web-dashboard)
for live inspection. The panel remains available during the transition.

In the [Herdr](https://herdr.dev) app, the dashboard is also a native panel: a Herdr mod (from
[`herdr/mods/trk/`](https://github.com/rodrigosetti/trk/blob/main/herdr/mods/trk/main.js), embedded in the binary). It reads
`trk dashboard --json`, the snapshot the terminal dashboard draws, and every button runs `trk`
itself, so both behave the same. Herdr labels the mod and new dashboard tabs `trk dashboard`.
**Global issues** shows your tracker on the space's machine. It includes work in every
checkout and work with no repository, even outside Git. The panel consumes the
[CLI's JSON contract](json.md).
The space picks a machine, not an issue namespace. Use the exact displayed ID
(including any leading zeroes) on that machine. See the [terminal tour](dashboard-tour.md)
for the same graph without Herdr.

```sh
trk herdr open                   # your dashboard as a tab in this Herdr space
trk herdr open --split right     # beside this terminal's pane instead (or: down)
```

Native **Issues / Automation** tabs switch views in tabs, splits, and the fixed first tab in the **trk**
layout. **Automation** combines separate **Workers** and **Waiting checks** sections. Waiting checks starts with **Upcoming**: the running condition shows elapsed seconds and
the runner's timeout, queued conditions show their position and estimated-start countdown,
and scheduled conditions show a countdown. Stalled conditions are marked explicitly; without
a live runner the header says **no runner** and no start ETA is invented. The header
otherwise shows **next pass in Ns · every Ns · runner pid N**. Countdowns tick each second.
The same schedule phases appear on waiting issue rows and in their details, rather than
treating every due condition as immediately runnable. Manual human-decision waits have no
handler and are not queued. **Run now** observes an executable waiting gate subject to its
replay policy: an early timer observation may remain pending, while an isolated production
gate cannot be forced to replay before its next scheduled observation.

Below Upcoming, **Completed** lists the latest 100 executions, newest first: UTC timestamp,
copyable issue ID, queue disposition, and duration in milliseconds. **Output** expands
the bounded observation summary or runner-error diagnostic as literal text, not
combined handler stdout/stderr. Queue dispositions describe lifecycle/delivery,
not observation evidence; consult the issue's exact structured gate result.
Truncated output is marked. Click a queue or history row to open issue details, including
closed issues; ID and Output clicks do not select the issue. **Failed only** filters history,
including failed runs and failure wakes, but not successful wakes, retries, or stale/skipped
results. It never hides Upcoming. Wake failures retain their diagnostic and next-action text.

The panel reads `condition_runs`, waiting schedules and `queue_runner` from the store-backed
`trk dashboard --json` snapshot, refreshed by long-polling `--wait-change` in both local
and remote spaces. Polling pauses while the window is hidden; buttons and `trk.refresh`
still load immediately. Older trk versions without this flag use a 10-second timer instead.
ETAs are estimates based on retained per-issue run durations,
with a 30-second default for conditions without history; earlier conditions can change their timing.
Runs survive panel/watcher restarts. Historical entries are unchanged; only executions
by an updated binary are recorded, and earlier lifecycle events are not backfilled.
The tracker retains 100 runs globally,
each with at most a 4096-byte UTF-8 output tail. View/filter/expansion choices are per-panel
memory; set `"view": "queue"` in mod props to start on Automation.

### Workers

Automation reads the same worker status as `trk worker list`: worker names, occupied/total
slots, selector, ready selection, last dispatch, retained launch diagnostics and next action.
Six workers are shown per page; **Previous workers / Next workers** or `j`/`k`, `g`/`G`
browse the fleet. Paused, no ready match, full, service down, failed dispatch and uncertain
launches have distinct text labels. Waiting-to-land sessions retain their occupied slots.
Click an occupied slot, or select it with `[`/`]` and press `Enter`, to reveal its issue.
These are installation workers. To inspect checkout-defined workers, use
`trk worker --repo PATH list` in a terminal. An issue filter does not change
worker scope. Only humans may start or stop workers or queue supervision.

**Start worker** (`s`) and **Pause new starts** (`x`) require confirmation and run the
worker lifecycle commands for the selected worker only. Pausing does not cancel sessions
or waiting checks. **Preview (no launch)** (`p`) runs `trk worker tick NAME --dry-run`;
its result shows what would start without launching or replacing dispatch history.
Commands remain pending until the CLI returns; failures and recovery hints appear in
the footer. `w` opens Automation and `i` returns to Issues. Rows and controls wrap in
narrow panels; the overview scrolls independently from issue details.

### Queue controls

The panel never starts the queue on load. The **Waiting checks** section has **Start checks**, **Stop checks**
and **Log** controls, for local and remote spaces alike. Start checks runs `trk queue start`:
**this enables queue intent for executable waiting gates, including session-requested merges**.
It starts or adopts supervision; success can mean supervisor-only startup or retry, not a live
runner. Manual human-decision waits have no handler and are not executed.
Stop requires a second click, then runs `trk queue stop` to disable queue intent and stop
verified local runners; remote runners stop at a disabled boundary. Queue controls do not
enable or disable worker admissions, and worker controls do not enable waiting checks.
Non-ID queue passes may also clean up eligible closed-as-done resources under the configured
cleanup policy; an issue's **Run now** action does not perform cleanup.
These settings belong to the user tracker, not the panel; closing a panel, space or Herdr
does not stop an enabled queue.

The noninteractive header chip reads the dashboard's observed `queue` status on both tabs,
separately from persisted enabled/disabled intent:
**queue running**, **queue working**, **queue stopped**, **queue restarting**,
**queue down** or **queue unmanaged**. Enabled intent alone does not mean a runner is live:
**restarting** means supervision is live without a runner; **down** means neither is live.
Its tooltip includes runner identity and the last failure, consecutive failure count and
restart backoff when present.
**Log** opens `trk queue log -f` in a pane below, pinned to the same tracker home.
The detached runner and its restart policy are owned by trk, not Herdr.

On upgrade, the panel stops live local hc terminals labelled `trk.queue.dir` for
the loaded tracker that the former supervisor left behind. It never starts a
replacement automatically. Legacy opted-in panels show a one-time migration hint
if queue intent has never been set; use Start to enable it explicitly.

### Dashboard controls

Each issue row and detail header shows a colored type badge, such as `change`.
Built-in types use consistent theme colors; custom types get a stable color from their name.
The type text stays readable in the theme's foreground color, with a full-name tooltip.
Issue IDs, types and repositories use shared, left-aligned columns across all issue groups.
The repository column shows a label or checkout name, with paths to distinguish
duplicates. Hover or inspect an issue to see its full checkout path. Unassociated
issues say **No repository**.
Titles wrap in the remaining width. Working-session spinners prefix the title, aligned with
its first line; links and other statuses stay below, with no empty row for spinner-only issues.
Column widths adapt to the list pane when resized; long IDs and custom type names wrap instead of being clipped.

The slim **Sort** row below the header orders issues within each group: **Priority**
(P0 first), **Updated** (newest first), **Created** (oldest first), or **Type** (A–Z).
Click a key to use its natural direction; click the active key again to reverse it.
The highlighted key's arrow shows ascending (↑) or descending (↓) order.
Priority ascending is the default, retaining priority then oldest-first order.
Ties always use priority, oldest creation time, then ID, even when reversing a key.
The five state groups—**NEEDS YOU**, **IN FLIGHT**, **WAITING**, **READY**, and **BLOCKED**—
stay at the top level with larger semibold headings. **Group: Off / Epic** on the Sort row
(or `e`) toggles epic subgroups inside every state group; grouping is off by default.
Epic sub-headers use smaller semibold names; both heading levels use theme foreground
for contrast in dark and light modes, with smaller counts beside them.
Each epic sub-header shows its name and count in that state. Rows beneath it receive 12px extra left indentation,
including rows under **No epic**. ID/type columns stay aligned across epic subgroups;
their shared widths reserve the indentation so titles still wrap within narrow panes.
Rows retain the selected sort and fixed tie-breaks; buckets rank by their top row's
selected sort value, then epic name. **No epic** is always last.
An entirely unassigned state group stays flat, without a **No epic** header or extra indentation.
Each epic sub-header has a separate disclosure arrow: **▾** expanded, **▸** collapsed.
Click the arrow to hide or reveal just that subgroup's issue rows; its name and total count
remain visible, including **No epic**. The same epic folds independently in each state group.
Epic folds start expanded and survive refreshes, sorting, state-group folding and toggling
grouping off/on within the panel. An entirely unassigned state group remains flat even if
its **No epic** subgroup was previously folded. With grouping off, rows show a dim epic tag.
A blocked row's `by` hint includes each blocker's epic when different from its own
(including **No epic** for an unassigned blocker).
Keyboard navigation follows the displayed issue order, skipping headers and folded rows.
Folding the selected issue's epic clears selection and closes its details. Changing sort or
toggling grouping otherwise keeps selection and details, unless grouping hides that issue
inside a folded epic. State-group folding is unchanged.
Sort, grouping and epic folds are in memory per panel, not saved across panel restarts.

The **Repository**, **Epic**, **Tag**, and **Issue** filters intersect. Choose
**All repositories** (the default), **No repository**, or an individual checkout,
including checkouts with no active issues. Issue matches an ID or title
(case-insensitive); each × clears only its own filter. Tag choices include retained
assignments whose definitions have been removed. Filter choices survive refreshes,
checkout moves and directory changes. Automation remains unfiltered.

Filters never change readiness or the workspace used by **Run**. A launch uses the
issue's stored checkout or its isolated session workspace. In details, inspect a
blocker's path or click a dependency to follow it, even outside the current filter.

Descriptions, saved answers and notes with [issue mentions](json.md#prose-mention-metadata)
have clickable references directly below the original Markdown. Click **#ID** to open
the issue, including a closed issue. Imported `path:ID` references keep their original
spelling and use the recorded import mapping, not the current folder. If a reference
is unknown or ambiguous, click it to see why it cannot open. **Back to ID** or `Esc`
returns to the preceding issue without changing filters. These reads do not add
dependencies or backlinks, and links to artifacts still open in the browser.

Rows show compact tag names below the title; hover for the complete name or click
to filter by it. Details show each assigned tag's full instruction text,
or an explicit notice if its definition was removed.

**New** (`c`) always starts with **No repository**, even with a repository filter.
To associate an issue, choose **Create in checkout** and check the displayed path.
The path comes from the space's first live terminal in tab order or, failing that,
its creation folder. It can be a checkout subdirectory or linked worktree; trk
validates the path and records the primary checkout. **No repository** switches
back. Both **Create** and **Open full editor…** use that choice.
There is no registration or trust prompt: selecting a checkout trusts its primary
`.trk/config.toml`, including executable instructions for later runs and gates.

**New** and **Edit** offer multi-tag selection from the tracker catalog; the panel
does not maintain tag definitions. **Save tags** applies additions/removals and
refreshes the result. Cancel (or Escape) discards unsaved choices. Removed definitions
can be retained or unassigned. **Open full editor…** opens the existing CLI editor
with saved assignments (New passes selected tags); use it for required issue fields
and other metadata.


Herdr mods are machine-wide and a space shows one once a pane or tab
there holds it, so `open` does both steps: it installs or refreshes the mod when needed, then
opens the panel in the space this terminal is in. Outside Herdr it uses the unique
local space matching your checkout or folder; `--space <id>` chooses explicitly.
The panel keeps the tracker home selected by `trk herdr open`, including `TRK_HOME`
overrides. It stays in that space across restarts until you close it. Opening again
goes to the panel that is there.

```sh
trk herdr install                # install trk mods and the single trk layout; does not activate it
herdr-app do layout.switch --name trk
herdr-app do layout.switch --name main  # revert to stock Herdr
trk herdr uninstall              # remove mods and unedited layout; preserve personal overrides
```

- The **trk** layout adds a fixed first dashboard tab to every space, including
  linked worktrees and non-Git folders. This virtual entry has no close control
  or drag behavior; the layout's close shortcuts ignore it. No local tracker or
  Git probe is required. Selection is remembered per space while the layout is
  active. Existing dashboard tabs, terminals, names, ordering and splits stay put.
  Peek, overlays, prompts and temporary keyboard focus transfers keep the fixed tab selected.
  Clicking a native tab (even the already-active underlying one), **Go to session**, and
  native tab/keyboard navigation return to ordinary work.
  Remote spaces use the remote machine's user tracker; an unreachable machine
  never falls back to local paths.
- Plain `trk herdr install` installs this layout and its `trk-tabs` and `trk-spaces` companions. Activation is
  separate: `herdr-app do layout.switch --name trk`; revert with
  `herdr-app do layout.switch --name main`. Stock `main` and unrelated layouts are untouched.
- Installation replaces the former split-view `trk` and sidebar-button `main-trk` variants.
  Previous layout files and their saved layout state are backed up under
  `~/.config/herdr-app/backups/trk-layouts/`, outside the selectable layouts directory.
  A previously selected `main-trk` migrates to `trk` through the running app; when the app
  is closed, only its persisted selection is migrated. Other layout selections are unchanged.
- Keyboard wrappers are derived from your existing global and `layout:trk` actions and written
  **only** to `layout:trk` in `keys.json`, never global overrides. Custom unrelated bindings
  and other sections survive. No guessed platform defaults are installed when keys are absent.
  Tab navigation includes the fixed first tab; closing it is ignored. Opening/navigation actions
  return to native tabs as appropriate. Uninstall removes matching generated wrappers, restoring
  native layout actions when needed, and preserves personal overrides.
  On macOS this preserves Cmd+1…9, Ctrl+Tab / Ctrl+Shift+Tab, Cmd+Shift+[ / ], Cmd+W and
  Cmd+Shift+W in this layout, routing them through the virtual-tab dispatcher. Other platforms
  retain their existing equivalents. More-specific personal terminal/mod bindings still win.
  **Native menus and direct built-in commands bypass these wrappers:** closing a tab/pane there
  can end the underlying terminal even while the virtual dashboard is shown. Herdr has no
  command-veto API; this layout does not change those native command semantics.
  Switch back to `main` before uninstalling.
- Refresh existing integrations explicitly with `trk herdr install --if-installed`.
  Neither `./install.sh` nor `trk install` is a mod upgrade. All three mod folders are machine-owned, while symlinked
  development copies are left alone. Legacy edited layouts are backed up before replacement;
  edits to the current `trk` layout survive later installs and refreshes. A machine snapshot
  under `backups/trk-layouts/installed.json` distinguishes installed files from personal edits.
- Issues are grouped as in the dashboard. A session whose agent Herdr reports as blocked moves to
  **Needs you**; a working one shows a spinner. New needs-you issues post a toast, and the Dock
  badge counts them once per machine rather than once per panel or checkout.
- In the **trk** layout only, space rows show compact **! Needs you**, **↻ In flight** and
  **○ Ready** counts; hover for all three labels and totals. Needs you is emphasized.
  Counts come from loaded dashboards, including claimed sessions Herdr reports as blocked,
  and update with those dashboards and live session status—there is no separate issue poller.
  All spaces on a machine share its last unfiltered counts, including unassociated
  issues. No data means no counts; a loaded empty tracker shows zeros. Closing the
  last dashboard or losing its connection removes those counts.
  Space names, Git ↑/↓ indicators and row interactions stay unchanged; switching to **main**
  restores Herdr’s original sidebar.
- Select an issue for its saved sections, notes and timeline, and to go to or peek at its session,
  run it, send text, resume, Run condition now, add notes, change priority, release, reopen or close.
  Each saved field has its original label and selectable Markdown answer, in filing order even
  after its type changes. Empty field lists show no content sections; legacy descriptions remain
  readable under **Description**. Notes stay in their own **Notes** section.
  Run and destructive buttons ask for a second click on the same button. Confirmation
  survives dashboard refreshes and has no timed expiry; changing selection, hiding details,
  or opening a prompt cancels it. Pending commands show in the status footer and cannot
  arm another confirmation. Completion clears the pending-command lock even after switching
  machines or hiding/reopening the fixed dashboard tab. CLI failures and hints appear in
  the status footer, or in an error toast if the dashboard has since changed context.
  Edit offers tag assignment and **Open full editor…** opens `trk edit` in a pane below.
  At widths of 720px or more, the list and details start at an equal 50/50 split;
  drag the divider to resize them. Each scrolls independently. Herdr keeps the split
  across repaints, issue selection, and hiding/reopening details in that window.
  Below 720px, details appear inline below the selected row, or above the list
  for an issue with no visible row.
  **Hide details** (or `Esc` after returning from followed references) closes the details pane.
  Click an issue or press `Enter` to reopen details; `j`/`k` keep them hidden while browsing.
- Click an issue ID in the list or detail header to copy it to the clipboard. The status line
  confirms the copy; selection and detail visibility stay unchanged.
- With the panel focused: `j`/`k` move, `Enter` opens, `a` goes to the session, `p` peeks,
  `s` sends, `m` adds a note, `v` resumes, `x` closes, `c` creates, `l` opens the
  issue's first link. With no prompt open, `o` cycles sort keys in their natural direction,
  and `O` reverses the active key; `e` toggles epic grouping. Link chips on a row and in the details open in the browser on click.
- `trk.new` and `trk.refresh` are mod commands for `keys.json`, for example
  `"global": { "ctrl-shift-i": "trk.new" }`. They reach a shown copy of the panel.
- By hand: `herdr-app do tab.new --mod trk`. `"select": "<id>"` opens it on an issue;
  `"folder": "/path/to/checkout"` offers a specific local folder for checkout filing.
  Set the initial sort with `"sort": "updated"` (newest first) or `"sort": "type"` (A–Z).
  Valid keys are `priority`, `updated`, `created`, and `type`; prefix `-` to reverse
  that key's natural direction (for example, `"sort": "-updated"` is oldest first).
  Invalid sort values fall back to Priority ascending. Set `"group": "epic"` to start
  with epic grouping on; omitted or other values start flat. For example:
  `herdr-app do tab.new --mod trk --props '{"sort": "updated", "group": "epic"}'`.
  Run the dashboard regressions with
  `node --experimental-vm-modules --test herdr/mods/*/*.test.mjs`.

