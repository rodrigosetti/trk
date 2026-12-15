# Installation, upgrades and stale guidance

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

`not_installed` means the selected user home (`TRK_HOME`, default `~/.trk`)
isn't initialized. Ask before running `trk install` once from any directory.
It creates the database and standalone configuration there and sets up the
shared skill under `HOME`, not in the checkout. No Git or launcher is required.
Use an absolute home across directory changes; managed runs propagate it.

Never bypass a legacy `TRK_DIR` or `--dir` refusal, reseed a partial home or
point the new CLI at project databases. Preserve the matching binaries and
complete trackers for separate offline import. Fresh setup checks for legacy
settings under `$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise
`~/.config/trk`. If found, stop for human review, backup and manual conversion;
there is no automatic inheritance. Check for stale project-local skills.

## Project cutover is human-operated

Finish legacy sessions on their original installation. Do not replace the
coordinating binary, switch homes mid-session, import live data or operate
supervision. A test home alone does not isolate shared skills, Git worktrees,
launcher endpoints or absolute paths. Use disposable homes and independent
repositories with test harnesses, never a live terminal destination.

Refer the operator to the [cutover runbook](https://rodrigosetti.github.io/trk/install-upgrade.html#human-cutover-runbook).
Pause worker and manual admissions **before** the last landing; drain the
old queue and sessions before stopping it. A plan marked `inspection_only`
cannot qualify for activation. Never clear claims, locks or evidence; after
normal recovery and backup the operator must plan again. `import apply` builds
separately; verification is not activation. Keep the exact review, mappings,
journal, backups and compatible binaries. See [recovery](recovery.md).
`unsupported_database` can indicate an unrecognized layout even at a familiar
version, including retained `schema25_*` migration archives. Stop and report
it. Preserve the entire source; never remove history to fit the importer.

For a compatible **per-user** upgrade, preview with `trk upgrade --json`
before opening the home with ordinary commands. Review shared and repository
settings, fields and `run ID --dry-run --full` for each affected context.
Never substitute `upgrade` or `install` for project import.

## Fresh setup and launcher selection

Fresh built-in installs without an explicit launcher choice prefer an already-running,
qualified local Rex for the first detected native harness (`omp`, `claude`, `codex`
or `pi`). Read-only capability probes pin its explicit Unix endpoint; they do not
install/start Rex or establish provider authentication, trust or harness readiness.
Rex is preferred, not required by either standard composition. Herdr, `hc`, tmux
and custom profiles remain supported alternatives. Set `[launcher] use = ["tmux"]`
or `["hc"]` while keeping the corresponding profile to select it for new CLI, batch,
worker and dashboard runs, regardless of Rex availability.
Ordinary upgrades preserve existing profiles/order. Keep the original named profiles for
retained attempts; never repurpose a name or infer provenance from today's defaults
or a terminal label. A failed explicitly selected Rex endpoint never silently
falls through to another launcher/server.

Schema-2 installs select `[compute] default` for the first detected harness
(`omp`, `claude`, `codex`, `opencode`, `pi`); they do not copy adapters or write
`[harness] prefer`. OpenCode is not a native Rex harness. With no harness detected,
the composition default remains and install warns to edit `[compute] default`.
If no launcher is usable, select/configure a supported profile before launch, or
use attended `trk run --foreground`. `--print` only prepares and claims; neither
path promises unattended attach/wake/resume. Tracking workflows need no launcher.
See the optional [first managed run](https://rodrigosetti.github.io/trk/first-managed-run.html)
for authentication, headless PATH/endpoint, qualified versions and local landing.

New `trk install` selects the `local` composition of `builtin:standard@1`
implicitly; `--bundle github` selects its GitHub PR composition and requires
authenticated `gh`. `--list-bundles` lists compositions without writes.
Removed `--preset` and `--list-presets` have no aliases; use the bundle flags.
Normal installs write user settings plus `schema = 2`,
`use = "std.compositions.local"` (or `.github`) and `[imports]`
`std = "builtin:standard@1"`, without copying agents, types or prompts.
`schema = 2` versions grammar; `@1` identifies the packaged bundle API, not fixed
contents or backward compatibility. Bundle exports, required fields, prompt
inputs, authority and workflow contracts may change between releases without a
new major. Review the current bundle and discover effective fields with `trk fields`.
Imports expose names; `use` activates a composition.
`--from FILE.toml` imports its canonical absolute path as `custom` and selects
`custom.compositions.local`; directory imports are unsupported. Custom-only and
minimal installs never implicitly activate standard. Minimal writes only schema
and identity. Have the operator drain work, stop automation and back up the
complete tracker home before upgrades. Only explicit `schema = 2`
configuration is supported. Unsupported or unversioned configurations refuse
without writes; `install --force` is rejected. Preserve historical issue content and
pinned routing rather than inventing replacements.
For mixed-launcher and skipped-release upgrades, review intervening migration notes
and check retained active, waiting, ended and replacement attempts, not just a
fresh-run preview. Preserve original routing, authority, history and unrelated
resources; changing launcher preference is not migration.

Preserved files can contain unusable removed references: explicitly update the
owning manifests/templates, routes, defaults and bindings, then inspect agent
checks/previews and issue dry-runs. Never substitute a different role, workflow,
landing or bundle version silently. Saved issues, answers/order, legacy text,
history and custom resources remain intact; do not invent answers or rewrite
historical content to repair configuration. Vendor a reviewed complete bundle
when exact contents are needed.

Release installs link the shared skill (default `~/.agents/skills/trk`, configured
paths relative to `HOME`) to the skill shipped beside the binary. Package upgrades
update the linked contents without opening the tracker. Standalone binaries use
an embedded copy. Use a separate release `--bin-dir` and skill path for pinning.

`trk whoami` reports `package` for a matching release link and `current` for a
matching embedded copy. These refer to the invoked binary, not checkout source.
Check `command -v trk` and `trk --version`. A `package-missing` or `package-outdated`
link is left alone; reinstall the matching package in its original directory.
After backup and upgrade review, ordinary `trk install` can refresh an exact
known shipped copy. It does not refresh Herdr. Unknown or changed directories,
extra files, custom symlinks (including harness aliases), and disabled paths are
preserved. Managed launch does not install checkout-local copies.

Correct stale custom instructions separately: replace `wait --condition` / `-c`
with eligible named gates discovered by `trk gates --issue ID --json`, or a manual
wait for a human decision; replace preset flags with bundle flags and directory
imports with explicit reviewed TOML manifests. Do not rewrite retained wait
evidence or change workflow authority to accommodate obsolete instructions.
See the [refresh procedure](https://rodrigosetti.github.io/trk/install-upgrade.html#refreshing-stale-generated-guidance).
