# Configuration lookup

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Select the catalog

`trk whoami --json` identifies the installation (`TRK_HOME`, default `~/.trk`)
and its user catalog. No checkout is inferred. With `--repo PATH`, the primary
checkout's optional `.trk/config.toml` overlays `TRK_HOME/config.toml`, even if
PATH is a linked worktree. Selecting a repository trusts its executable settings.
A missing manifest means inheritance; an invalid one blocks that catalog.
Inspect sources with `trk fields --repo PATH --verbose --json`; omit `--repo`
for the user catalog. Issue previews use the issue's stored association.

## Standard `trk_config` assignments

Discover fields in the intended scope. The standard contract uses
`requested_change` and `validation_criteria`; `requested_local_change` is
historical. Do not edit imported answers to make a launch succeed.

Require both role and workflow authority. Check the issue and the recorded
target before writing. Only the selected manifest is in scope, not its parent,
imports, tracker database, runtime files, source or other checkouts. Stop and
report a mismatch or path escape; never switch scopes to fix a missing override.

- **No repository:** work from session scratch; edit only `TRK_HOME/config.toml`.
  Never stage or commit user settings.
- **Repository:** edit only `<primary-root>/.trk/config.toml`. Confirm the primary
  checkout and configured base before editing and again before committing.
  After successful validation, commit only your changes to already tracked
  settings on that base. Never add untracked or ignored files.

After the final edit run `trk agent check --repo PATH --json` for the selected
repository. For a user change run `trk agent check --json` and check every
accessible affected repository with `--repo PATH`. Use existing issues in
those contexts for `trk agent preview AGENT --issue ID --json` and
`trk run ID --dry-run --full --json`. Never launch for validation. Record
sources, checks, outcomes and unavailable contexts with reasons. Failed checks
or insufficient evidence block completion. Follow the workflow's direct close
or release rules, not a branch landing.

For migration refusals, read [installation](installation.md).
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html)
for all settings and agent, type, and prompt lookup rules.
