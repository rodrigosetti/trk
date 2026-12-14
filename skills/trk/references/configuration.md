# Configuration lookup

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Configuration

The selected home (`TRK_HOME`, default `~/.trk`) contains `config.toml`.
Check `trk whoami --json` for the actual location. It is standalone schema 2:
no checkout discovery or automatic inheritance from prior user settings.
For migration refusals, read [installation](installation.md).
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html)
for all settings and agent, type, and prompt lookup rules.
