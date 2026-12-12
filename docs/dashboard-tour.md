# A real dashboard tour

The Harbor project is fictional. The recording contains real `trk` CLI and TUI
output captured through a pseudo-terminal, not rendered dashboard fixtures.
The tide-note issue is filed, edited, unblocked, claimed in a Git worktree,
committed, accepted by `local-merged`, verified and landed in the demo's `main`.
No production issues or credentials are used. No coding-agent harness is launched.

## Play without uploading

From the repository root:

```sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory docs
```

Open <http://127.0.0.1:8765/media/dashboard/>. The player, recording, stylesheet
and chapter index are all checked in; playback makes no external requests.
GitHub displays the [short GIF](media/dashboard/preview.gif), but does not execute
the [HTML player](media/dashboard/index.html) in its file viewer.
Alternatively download [the asciicast](media/dashboard/tour.cast) and run
`asciinema play tour.cast`. Use the player timeline, chapter buttons, speed control
and fullscreen for the complete tour.

The inline preview is a short excerpt of this same capture, not a second demo.
The full terminal is 110 columns by 38 rows, briefly expanded for the help overlay.

One absolute queue-log path in the worker details is visibly labeled
`[local demo log path redacted]`. The redaction preserves the original cell
width and event timestamps; all dashboard state and actions are untouched.
The recorder applies this privacy-only transformation automatically.

## Boundaries

- Worker start/pause and queue start/stop are human-only. Confirmation dialogs are
  opened and cancelled where available; immediate start keys are only documented.
  Worker configuration is not evidence that a worker has been enabled.
- The demo runs one explicit queue pass against its own tide issue, not a watcher.
  A stopped watcher and a completed gate check are separate facts.
- `r` opens a real run confirmation, then cancels. `a` and `s` show the real
  no-terminal refusal. A claim is not a live harness session. Actual attach/send,
  occupied worker slots, same-session wake and resume require a qualified live
  launcher/harness and are not fabricated here.
- The terminal dashboard's `v` now opens an instructions prompt for waiting
  issues. Replacement is off by default; the recorder demonstrates the opt-in
  toggle and cancels without submitting. The checked-in capture predates this
  prompt and shows the old refusal. No human resume or agent impersonation is performed.
- Queue health variants requiring a human-enabled watcher (running, restarting,
  down) or a failed supervisor are prerequisites, not staged screens.

## Reproduce the recording

Requirements: macOS or another Unix PTY platform, Git, Python 3, Cargo/Rust,
`vi`, `jq`, `ffmpeg`, Pillow 10.4.0 and pyte 0.8.2. The checked-in preview uses
Menlo 14; on other systems pass a monospace font to the renderer's `--font`.

The tour is edited at chapter boundaries from real PTY takes. One early close
attempt visibly hits the agent active-claim guard; the continuation claims that
same blocker before closing it. This is a real refusal, not a simulated error.

Run from a dedicated worktree. Keep the parent tracker identity unchanged. The
recorder creates only `target/dashboard-tour/harbor`, refuses an existing demo
or capture, isolates the child's tracker/user configuration, retains agent
attribution and removes managed-run authority **only inside the disposable demo**.
It never writes SQLite directly. Do not point it at an existing project.

```sh
cargo build --locked -p trk-cli --bin trk
uv pip install --target target/tour-tools pyte==0.8.2 Pillow==10.4.0
PYTHONPATH=target/tour-tools python3 scripts/dashboard_tour.py prepare
```

Commit the two seed files (`.gitignore`, `harbor.txt`) in the disposable Harbor
repository using your normal selective-commit tooling. Move an existing capture
aside before recording a replacement; do not delete unrelated files.

```sh
PYTHONPATH=target/tour-tools python3 scripts/dashboard_tour.py record
```

At `COMMIT_CHECKPOINT`, commit the actual modified `harbor.txt` in the issue
worktree named in `target/dashboard-tour/harbor/.trk/tour-ids.json`. Then create
`target/dashboard-tour/continue`. This off-screen commit-tool pause is omitted
from the capture's clock; all other output and pacing are real PTY events.
The recorder resumes with the commit log and a real local landing gate. It never
starts/stops the waiting queue or workers. It leaves the disposable repository
in place for inspection.

For the final contextual chapter, keep a loopback-only server running in another
terminal (the chapter creates its fictional `guide.html` before opening it):

```sh
python3 -m http.server 8766 --bind 127.0.0.1 \
  --directory target/dashboard-tour/harbor/.trk/spec
```

Then run:

```sh
PYTHONPATH=target/tour-tools python3 scripts/dashboard_tour_extras.py
```

This chapter opens only that local guide through the TUI's first-link key and a
real mouse click. Stop the server afterward. It also files an issue through
`c` → `vi` → save, demonstrates the no-occupied-worker-slot prerequisite, and
opens the `v` prompt, types a draft, toggles replacement, then cancels without
authorizing either resume or a new launch.

The recording and chapter index are written to `docs/media/dashboard/`. Render
the GIF with the start/duration listed in the feature index below:

```sh
PYTHONPATH=target/tour-tools python3 scripts/render_dashboard_tour.py \
  docs/media/dashboard/tour.cast docs/media/dashboard/preview.gif \
  --start 23 --duration 20
```

The renderer replays captured output (including alternate buffers and terminal
resizes), then samples four frames per second. It does not reconstruct tracker
state. The offline player is the unmodified asciinema-player 3.19.0 bundle,
vendored with its [Apache-2.0 license](media/dashboard/PLAYER-LICENSE).

## Feature-to-timestamp index

Times are the asciicast's original clock. Review this index alongside
[`HELP`](../crates/trk-cli/src/dashboard/ui.rs),
[`normal_key` / `automation_key`](../crates/trk-cli/src/dashboard.rs) and the
contextual footer, tag picker and confirmation overlays. Key aliases share a row;
the recording does not imply that every alias invokes a separate feature.

| Time | Feature and observed behavior |
| --- | --- |
| 00:03 | File the tide-note issue with required scope/acceptance answers and an existing epic. |
| 00:07 | Real populated dashboard: Needs you, In flight, Ready and Blocked; counts, activity and contextual footer. Waiting appears after gate acceptance. |
| 00:10 | `?`: full current help, with a real terminal resize so the whole overlay fits. |
| 00:17 | `Enter` folds/unfolds a state header; `g`/`G` select first/last; `j`/`k` and arrows are equivalent movement. |
| 00:23 | `/` searches the title; `Esc` clears. `Enter` opens detail, `g`/`G` scroll to beginning/end; `J`/`K`, PgDn/PgUp, Space and Ctrl-D/Ctrl-U are paging equivalents. |
| 00:32 | `p`: priority picker; set P1. `m`: add a real note, visible in activity/history. |
| 00:38 | `t`: toggle a configured tag and save; reopen, clear the draft with `c`, then cancel without saving. |
| 00:49 | CLI title/tag edit, fictional specification link and blocker edge; the dashboard refreshes from real persisted data. |
| 00:59 | `e`: real `vi` handoff, edit the title and save back into the dashboard. |
| 01:06 | `r` on blocked work is refused; detail shows the blocker and its all-blockers policy. |
| 01:18 | `T`: tag filter, `[unset]`, clear; text search separately; `E`: toggle epic grouping off/on. Combined filtering appears in chapter 08. |
| 01:35 | Closing without an active agent claim is refused. Chapter 02b continues with a normal claim, not an identity change or forced override. |
| 01:51 | Claim the blocker normally; `x` → `d` closes the owned claim as done, making the dependent work ready. |
| 02:04 | Ready issue `r` confirmation, cancelled. `a` and `s` each show the real missing-session-terminal prerequisite. |
| 02:16 | Create the tide issue's real Git branch/worktree, bind its claim, inspect session/lease diagnostics and history. No terminal or live session is claimed. |
| 02:33 | `u` release and `R` reap confirmations, both cancelled; unknown/missing session liveness is not fabricated. |
| 02:42 | Inspect the actual commit; accept `local-merged`. At 02:49 the real Waiting group appears with the accepted gate and no prior check. |
| 03:00 | `w`: Automation; workers are configured, not enabled. `p` executes a read-only worker preview; `g`/`G` scroll the retained result. |
| 03:13 | Worker `s` start and `x` pause confirmations, cancelled; existing sessions/checks would not be cancelled by pausing admission. |
| 03:26 | `Tab` focuses Waiting checks; `X` stop-queue confirmation, cancelled. `S` immediate queue start is visible in the contextual hints, not pressed. |
| 03:39 | One explicit demo-issue queue pass actually verifies and lands the accepted revision. Read the landed file, then the issue's real `closed` / `done` result. |
| 03:55 | Separate Waiting checks pane after landing: stopped queue and the remaining manual human wait. Completed issues leave this pane; chapter 09 inspects the retained CLI receipt. |
| 04:05 | `L` follows the real queue log; this one-shot run has no watcher log stream. Ctrl-C returns to the dashboard. |
| 04:18 | Manual-wait details show the human recovery command. `o` reopen confirmation is opened and cancelled, not used to restore agent authority. |
| 04:31 | Release confirmation, cancelled; ordinary own-claim CLI release returns work to Ready. Claim another fictional issue, then `x` → `a` closes it as abandoned. |
| 04:51 | Current help again, followed by the end of the lifecycle chapters. `q` returns to the shell throughout. |
| 05:09 | `c` opens the real editor. Enter a complete issue with required answers, save, then inspect the persisted issue detail. |
| 05:26 | `l` opens the loopback-only fictional guide. At 05:31 a real mouse click on the rendered detail URL opens the same guide. |
| 05:37 | The checked-in capture shows an older build refusing `v` on a waiting issue. Current recordings open and cancel the Resume prompt. |
| 05:47 | Automation details: left/right select occupied slots; Enter reports the real no-occupied-issue prerequisite rather than inventing an owned session. |
| 05:57 | Tag picker: Home/End and PgUp/PgDn navigation; `h`/`l` horizontally scroll a deliberately long approved name/instructions. |
| 06:10 | Ctrl-C exits the dashboard; earlier chapters demonstrate `q`. |
| 06:19 | Assign the docs tag to the dependent dock-sign issue. Fold its epic, search to reveal folded matches, combine `/Print` with `T` → docs, then `Esc` clears both filters and restores the original fold. |
| 06:47 | Read the completed issue's retained CLI gate receipt: `satisfied`, `published`, verification exit 0 and identical accepted/verified/published revisions. Then read the actual empty watcher log. |

## Capture facts

- Complete tour: **7m 03s**; GIF excerpt: **00:23–00:43**, 4 fps.
- CLI built from repository revision `111cc10`; fictional local landing revision
  `eaf6f61a735dc05ea1372f69ac8b2464049c7199`.
- The demo's gate returned `satisfied` / `passed`, stage `published`, with equal
  accepted, verified and published revisions and verification exit 0.
- The configured verification was
  `grep -q 'Local tide times' harbor.txt`; the landed file contains that note.
- Closed issues leave the live issue list; the counts, CLI result and retained
  CLI landing receipt show completion. There is no invented Closed subview.

Actual enabled workers, occupied slots, authenticated harness attach/send,
human resume/reopen, supervisor failures and queue health transitions require
the prerequisites listed above. The tour shows their controls and boundaries;
it is not an unattended launcher qualification or a claim that those gated
operations ran.
