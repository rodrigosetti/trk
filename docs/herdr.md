# Herdr after the dashboard upgrade

[Herdr](https://herdr.dev) still launches and focuses sessions. It does not
need a trk mod, custom layout or new launcher profile. Keep `herdr-app`, `hc`
and the [profiles used by existing runs](launchers.md). Upgrading trk does
not remove, refresh or deactivate previously installed panels. `trk herdr`
and the terminal dashboard are no longer shipped.

## Move from the panel to the browser

1. On **each tracker host**, note the `TRK_HOME` used by the old panel.
   Check `trk whoami --json` there. Do not substitute a local installation
   for a remote space. Stop the old server with its matching binary before
   switching versions. Follow the [normal upgrade precautions](install-upgrade.md).
2. Run `trk dashboard` in a terminal and [pair the browser](install-upgrade.md#try-the-web-dashboard).
   Compare the issues with `trk dashboard --json`. Use `Ctrl`/`⌘`+`K` to find
   an exact `#ID`, `W` for Automation and `?` for shortcuts. Select the run
   ID to send a message or review a wait. For the Herdr pane, use
   `trk attach ID --run RUN_ID` on the launcher host. Do not launch another
   copy to reconnect.
3. Switch from the fixed virtual tab to the stock layout with
   `herdr-app do layout.switch --name main`. **Do not close the virtual tab
   with a native close command**: it may close the underlying terminal.
   Close only ordinary trk mod tabs or splits you can positively identify.
   Leave issue tabs, user splits, running terminals and spaces alone.
   Check `trk sessions --json` and `herdr-app ls` before and after.

## Optional cleanup of old files

Leaving inactive files in place is fine. To retire them, back up the complete
`~/.config/herdr-app/` directory first. Wait until you can safely quit Herdr
without interrupting any sessions. With the app closed:

- Inspect `mods/trk/`, `mods/trk-tabs/`, `mods/trk-spaces/`, `layouts/trk.json`
  and `layouts/trk.svg`. Move only verified trk files to a private archive
  **outside** the app directory. Preserve edits, development symlinks and
  their targets. Keep `backups/trk-layouts/` (including `installed.json`),
  saved layout state and any personal or older `main-trk` layouts for review.
- In `keys.json`, review only `layout:trk` entries whose actions start with
  `trk-tabs.dispatch:`. Restore personal actions from your backup; remove only
  generated duplicates if desired. Review any shortcuts you added for `trk.new`
  or `trk.refresh`. Do not discard the file, global bindings or unrelated
  overrides. Remove obsolete panel open/refresh commands from your own startup
  scripts. If ownership is unclear, keep the files and use `main`.
- Reopen Herdr and verify native tabs and shortcuts. Restore archived files
  if needed. This is not session cleanup: never use `trk gc` or delete tracker
  data to remove a panel. [Session cleanup](cleanup.md) is separately scoped
  to recorded resources.
