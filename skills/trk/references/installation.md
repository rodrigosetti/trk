# Installation, upgrades and stale guidance

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

`not_installed` means trk has not been set up in this project. Ask the user before running `trk install` in the project's root: it creates `.trk/` (the database and config, ignored by git) and installs this skill. Each project has its own database; commands do not search other repositories.

Fresh built-in installs without an explicit launcher choice prefer an already-running,
qualified local Rex for the first detected native harness (`omp`, `claude`, `codex`
or `pi`). Read-only capability probes pin its explicit Unix endpoint; they do not
install/start Rex or establish provider authentication, trust or harness readiness.
Rex is preferred, not required by either standard composition. Herdr, `hc`, tmux
and custom profiles remain supported alternatives. Set `[launcher] use = ["tmux"]`
or `["hc"]` while keeping the corresponding profile to select it for new CLI, batch,
worker and dashboard runs, regardless of Rex availability.
Ordinary upgrades preserve existing profiles/order; fresh installs inherit authored
shared launcher choices and profile records. Keep the original named profiles for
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
Normal installs write full project/machine settings plus `schema = 2`,
`use = "std.compositions.local"` (or `.github`) and `[imports]`
`std = "builtin:standard@1"`, without copying agents, types or prompts.
`schema = 2` versions grammar; `@1` identifies the packaged bundle API, not fixed
contents or backward compatibility. Bundle exports, required fields, prompt
inputs, authority and workflow contracts may change between releases without a
new major. Review the current bundle and discover effective fields with `trk fields`.
Imports expose names; `use` activates a composition.
`--from FILE.toml` imports its canonical absolute path as `custom` and selects
`custom.compositions.local`; directory imports are unsupported. Custom-only and
minimal installs never implicitly activate standard. Minimal retains identity/base
settings and shared-user inheritance without local resource copies.
Finish sessions and back up `.trk/` before upgrades. Only explicit `schema = 2`
configuration is supported. Unsupported or unversioned configurations refuse
without writes; `--force` is not migration. Preserve historical issue content and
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

Release installs link the configured project skill path to the skill shipped
beside the binary. Package upgrades update that link's contents without opening
the project. Standalone binaries use an embedded copy instead. To pin guidance
and binary together, use a separate release `--bin-dir` for project setup and
managed runs rather than upgrading that directory.

`trk whoami` reports `package` for a matching release link and `current` for a
matching embedded copy. These refer to the invoked binary, not checkout source.
Check `command -v trk` and `trk --version`. A `package-missing` or `package-outdated`
link is left alone; reinstall the matching package in its original directory.
After backup and upgrade review, ordinary `trk install` can migrate an exact
known shipped copy, apply database migrations and refresh installed Herdr mods.
Never use `--force` to refresh guidance. Unknown or changed directories, extra
files, custom symlinks (including harness aliases), and disabled paths are
preserved by both install and managed launch.

Correct stale custom instructions separately: replace `wait --condition` / `-c`
with eligible named gates discovered by `trk gates --issue ID --json`, or a manual
wait for a human decision; replace preset flags with bundle flags and directory
imports with explicit reviewed TOML manifests. Do not rewrite retained wait
evidence or change workflow authority to accommodate obsolete instructions.
See the [refresh procedure](https://rodrigosetti.github.io/trk/install-upgrade.html#refreshing-stale-generated-guidance).
