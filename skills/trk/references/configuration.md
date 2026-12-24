# Configuration lookup

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Select the catalog

`trk whoami --json` identifies the installation (`TRK_HOME`, default `~/.trk`)
and its user catalog. No checkout is inferred. `trk whoami --repo PATH --json`
shows the effective repository context. The primary checkout's optional
`.trk/config.toml` overlays the installation's `config.toml`, even if PATH is a
linked worktree. There is no registration or trust prompt: selection trusts
even ignored settings, including verification, launcher and gate commands.
Inspect an unfamiliar checkout before choosing it for automated work.

A missing manifest means inheritance. An invalid one blocks operations requiring
that catalog; there is no fallback to the user's route. Independent filing and
global lists do not depend on the current checkout's manifest. `list --repo PATH`
is only a filter, not a catalog check. For discovery use
`trk fields --repo PATH --type TYPE --verbose --json` and
`trk agent list --repo PATH --json`; omit `--repo` for the user catalog. Issue
previews use the stored association, so do not combine `--issue` and `--repo`.

Use explicit `schema = 2` manifests. Imports expose resources; `use` selects
a composition. Check `origin` and `context` in verbose fields output rather
than guessing which manifest owns a route or setting. `[issues] default_type`
selects the associated default; `default_type_without_repository` selects the
independent one. A fallback to `default_type` must be valid without Git;
if no default fits, choose a suitable active type explicitly. The primary checkout's
`[issues] prefix` overrides the folder-derived slug for new repository IDs; use
1–12 ASCII lowercase letters or digits. The user root and imported manifests do
not supply a prefix. `[user]`,
`[claims]`, `[queue]`, `[wait]`, `[capacity]`, `[skill]` and `[run] worktrees`
belong to the installation, not the overlay. Worker definitions are scoped;
see [sessions](sessions.md).

## Standard `trk_config` assignments

Discover fields in the intended scope. The standard contract uses
`requested_change` and `validation_criteria`; `requested_local_change` is
historical. Do not edit imported answers to make a launch succeed.

Require both role and workflow authority. Confirm the issue and the recorded
`workspace.configuration` before writing. Only the selected manifest is in scope, not its parent,
imports, tracker database, runtime files, source or other checkouts. Stop and
report a mismatch or path escape; never switch scopes to fix a missing override.

- **No repository:** work from session scratch; edit only `TRK_HOME/config.toml`.
  Never stage or commit user settings.
- **Repository:** edit only `<primary-root>/.trk/config.toml`. Use `git worktree
  list --porcelain`, `git rev-parse --show-toplevel` and `git branch --show-current`
  to confirm the primary checkout and configured base before editing and again
  before committing. Check tracked and ignored status. Do not switch branches,
  reset changes or edit the issue worktree.
  After successful validation, commit only your changes to already tracked
  settings on that base. Never add untracked or ignored files.

After the final edit run `trk agent check --repo PATH --json` for the selected
repository. For a user change run `trk agent check --json` and check every
accessible affected repository with `--repo PATH` (inspect `trk repo list --json`).
Use existing issues in those contexts for `trk agent preview AGENT --issue ID --json` and
`trk run ID --dry-run --full --json`. Never launch for validation. Record
sources, checks, outcomes and unavailable contexts with reasons. Failed checks
or insufficient evidence block completion. Release with the blocker; otherwise
record the verified outcome and close directly. No `trk wait`, PR or branch landing.

For migration refusals, read [installation](installation.md).
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html)
for all settings and agent, type, and prompt lookup rules.
