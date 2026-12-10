# Configuration lookup

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Configuration

Project settings live in `.trk/config.toml`. User settings live in `config.toml`
under `$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise `~/.config/trk`.
Settings resolve per key: **built-in defaults < user < project**.
`trk whoami --json` shows the resolved user directory. Normal installs write full
project settings; remove project keys to inherit their user-level values.
See the [configuration reference](https://rodrigosetti.github.io/trk/configuration.html)
for all settings and agent, type, and prompt lookup rules.
