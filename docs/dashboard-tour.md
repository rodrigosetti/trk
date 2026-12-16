# Dashboard tour

This recording shows the deprecated terminal UI. Use `trk dashboard --terminal`
to follow along; `trk dashboard` now opens the [web console](install-upgrade.md#try-the-web-dashboard).

[Play the Harbor tour](media/dashboard/index.html) · [Download the asciicast](media/dashboard/tour.cast)

A passenger notice needs a reliable source for tide times. The research belongs
to no repository; the notice belongs to the `harbor` checkout. Both appear in
one dashboard. Watch what happens to the blocked change when you filter out its
prerequisite, then when you actually finish it.

[![Filtering independent work and the Harbor checkout](media/dashboard/preview.gif)](media/dashboard/index.html)

## Follow the chapters

Use the chapter buttons to jump to each step. This is real CLI and terminal UI
output from a disposable installation, not a set of example screens.

| Chapter | What to look for |
| --- | --- |
| Filing | Both issues are filed from inside Git. Only `--repo .` associates the change. Exact IDs make the dependency; `#ID` in the note is a separate, navigable mention. |
| Filters | `B` switches between all work, **No repository** and the checkout. `c` still starts at **No repository**. `/` finds the notice, `Enter` opens it and `#` follows the note across the filter. `Esc` returns. |
| Readiness | Closing the claimed research as done unblocks the change. Inspect `trk ready --repo .`, change priority (`p`), apply a tag (`t`), add a note (`m`) and cancel a run (`r`). |
| Worktree | A manual claim records the actual linked worktree. The `trk/` in the Git branch is not part of the ID. The change is committed between takes. |
| Waiting | `local-merged` accepts the committed work. `w` opens Automation; `Tab` moves between workers, details and waiting checks. Worker admission is separate from queue supervision. |
| Landing | A single explicit check verifies and lands the change in the fixture's `main`. Compare the file, final state and retained publication receipt. |

In the issue list, `—` means no repository. A filter changes only what you see;
readiness still depends on the full graph. No registration is needed. Selecting
a checkout trusts the primary checkout's optional `.trk/config.toml`, including
its verification command. Here that command checks `harbor.txt` for the local
tide note. The fixture's user settings and database live outside the checkout.

Press `?` in your own dashboard for all keys. No worker, supervisor, launcher or
agent harness is started in the tour. For an actual agent launch see
[Your first managed run](first-managed-run.md); for the native panel see [Herdr](herdr.md).

## Play offline

From the source root:

```sh
python3 -m http.server 8765 --bind 127.0.0.1 --directory docs
```

Open <http://127.0.0.1:8765/media/dashboard/>. The player, recording, stylesheet
and chapter index are local. GitHub's file viewer displays the GIF but does not
run the player. You can also use `asciinema play docs/media/dashboard/tour.cast`.

## Reproduce the recording

Use a dedicated worktree with Git, Rust, Python 3.12, `uv`, `jq`, `ffmpeg` and a
Unix PTY. The recorder refuses an existing `target/dashboard-tour`. It sets an
isolated `HOME`, `TRK_HOME`, agent identity and Git boundary **only in the demo
processes**. Do not substitute an existing tracker or repository.

```sh
cargo build --locked -p trk-cli --bin trk
uv pip install --target target/tour-tools pyte==0.8.2 Pillow==10.4.0
export PYTHONPATH="$PWD/target/tour-tools"
python3 scripts/dashboard_tour.py prepare
```

1. Commit only `.gitignore` and `harbor.txt` in `target/dashboard-tour/harbor`.
2. Run `python3 scripts/dashboard_tour.py record` from the source root. Commit
   only the modified `harbor.txt` in `target/dashboard-tour/tide` on its issue branch.
3. Run `python3 scripts/dashboard_tour.py finish` from the source root. It appends
   the second take and runs the one-shot check in the disposable installation.
4. Review `target/dashboard-tour/capture/` for private path fragments and verify
   the receipt before copying `tour.cast` and `chapters.json` to `docs/media/dashboard/`.
   Reading pauses are added between inputs; the recorder masks the local source
   path at equal width. No dashboard state is injected.

Render a 20-second excerpt starting at the Filters chapter. The renderer replays
all preceding output before sampling four frames per second. The checked-in GIF
uses Menlo 14; supply `--font PATH` for another monospace font.

```sh
media=docs/media/dashboard
python3 scripts/render_dashboard_tour.py "$media/tour.cast" "$media/preview.gif" \
  --start "$(jq '.[1][0]' "$media/chapters.json")" --duration 20
```

The offline player uses asciinema-player 3.19.0, vendored with its
[Apache-2.0 license](media/dashboard/PLAYER-LICENSE).
