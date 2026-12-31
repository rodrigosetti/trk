# Web dashboard

<video controls playsinline preload="metadata" width="100%" poster="media/dashboard.jpg" aria-label="trk web dashboard tour">
  <source src="media/dashboard.mp4" type="video/mp4">
  <a href="media/dashboard.mp4">Watch the dashboard tour (MP4)</a>
</video>

This silent tour follows a blocker across repositories, previews a Git worktree
launch without starting it, and shows a queued landing check.

## Open the dashboard

After [setting up trk](introduction.md#install-and-open-trk), run `trk dashboard`
in a private terminal. This starts the local server if needed and opens the
browser. Check that the address matches the printed `http://127.0.0.1:PORT/`
URL, paste the separate one-use code within 60 seconds, and look for **Live**.
If the machine has no desktop opener, use `trk dashboard --no-open` and open
that URL manually on the same machine. The code is printed only to terminal
stderr. Don't put it in the URL, a log, or a recording.

**Pair only trusted devices.** A dashboard paired as a configured user can
make changes and authorize code execution on the tracker host. With no user
email configured, access is read-only. To enable writes, set `email` under
`[user]` in the tracker home's `config.toml` (`~/.trk/config.toml` by default).
Restart that local server with `trk server stop` followed by `trk dashboard`,
and pair again. Stop disconnects dashboard streams and waits for work already
admitted; it does not disable automation or end agent sessions. The shell
actor does not set the browser identity.

Reloading the same tab keeps the pairing while it’s valid. A new tab, a server
restart, or 24 hours without interaction requires a new code. Background
refresh, event streams and open terminals do not keep a session active. For
another trusted machine, see [private HTTPS with Tailscale](install-upgrade.md#private-https-with-tailscale).

## Find work and follow blockers

- On **Issues**, filter by repository, epic, type, priority, status or tag.
  Values within one filter match any selection; different filters apply
  together. Counts reflect the other filters and search. **Reset filters**
  returns to active work. Epics and saved views include closed issues by
  default; use **Active only** or **All statuses** to change what you see.
- Press `/` to search visible work, `j` or `k` to move, and Enter to inspect.
  Press `Ctrl`/`⌘`+`K` to find an exact `#ID` even outside the current filters.
  Press `?` for shortcuts.
- In an issue, open **Graph** to explore prerequisites and dependents. Use
  **Only unresolved blockers** and **Show path** to see what holds up work,
  even across repositories. Press Esc or use browser Back to return without
  losing your filters.
- **Epics** shows progress across checkouts; archived epics are hidden unless
  you ask for them. Open an epic to see its issues, including closed history.
  **Saved views** can run configured `@view` queries or save a set of filters
  in your browser. Filters never change the dependency graph or readiness.

If you’re new to filing, follow [File your first issue](introduction.md#file-your-first-issue).
Editing, adding a note or blocker, claiming, and releasing are real writes and
can make work eligible for automation. Only blockers closed as done count as
satisfied. Changing the issue type replaces its answers.

## Preview and steer agent runs

Tracking needs no agent, launcher, or separate frontend. A managed run needs
an installed, authenticated coding agent and a configured launcher. See
[Your first managed run](first-managed-run.md) for setup and a verified landing.

On a ready issue, choose **Preview launch** and select a profile. Optionally
enter a multiline **Launch message**. It is appended as written to the initial
prompt for this run only, not saved as an issue note. Choose **Check destination**
to review the checkout, workspace, base and landing plan. To edit the message
during review, choose **Change destination** and check again.
If the selected launcher cannot carry the message, shorten or edit it and
check again; the issue is not claimed.
With Rex, check which named session will be created or reused. **Launch
session** starts real work; its link selects that specific attempt. In the
CLI, preview with `trk run ID --dry-run --full`.

Use **Resume session** only when you intend to authorize the original waiting
agent to continue. Sending a message does not restore a claim or prove the
agent received it. The Rex **Terminal** grants shell-equivalent access to an
existing pane and scrollback. See [browser terminal requirements](launchers.md#browser-terminal)
and [session controls](sessions.md#from-the-browser).

## Watch checks and landing

**Queue** shows scheduled and running checks, what is blocking them, and
recent outcomes. Open the issue for its wait and landing evidence. **Workers**
shows what supervised agents can pick up and what is using their slots.
[Waiting and queue](waiting-and-queue.md#inspecting-the-schedule-and-locks)
describes the inspection commands and landing policies. Pausing a worker
does not stop its sessions, queued resumptions or gate checks. Waiting sessions
remain owned but use no slot; eligible resumptions come before new launches.
Starting the queue can land
changes; even opening the dashboard resumes already enabled automation.

To receive alerts about new attention items, turn on **Desktop notifications**
and allow them in the browser. They apply to this tab and do not repeat old
alerts on reload or reconnect.

## Recover without repeating a write

If a revision is stale, compare the latest values with your draft, reconcile
them, and preview again. Reload the catalog if it changed. If denied, check
the paired user and current claim. If the reply was lost, keep the tab open
and select **Retry same request** instead of filing again or retrying through
the CLI. Reloading loses the in-memory draft and retry key. If the tab or
server is gone, inspect the issue and actor history before deciding what remains.
See [API recovery](json.md#sessions-and-writes).

A disconnected view retries and resyncs. After a server restart, use the new
printed address. To end a disposable trial, close the tab and run `trk server
stop` with that trial’s binary and home. This does not undo writes, disable
automation, or end launched sessions. For candidate qualification before
cutover, see the [packaged browser trial](development.md#web-console) and
[terminal release check](development.md#terminal-release-check).
