## Configuration

User and repository configuration require explicit `schema = 2` and use the
[catalog and run-plan compiler](config-schema-2.md). Unversioned or unsupported
configuration is refused without writes; it is never interpreted as defaults.

The standard bundle follows the installed binary and may change incompatibly
between releases even while named `builtin:standard@1`; `@1` is not a content pin
or a backward-compatibility guarantee. See the schema-2 reference for
[exact public exports and required field names](config-schema-2.md#current-public-exports-and-required-filing-fields),
[prompt inputs and trust boundaries](config-schema-2.md#prompt-inputs-and-trust-boundaries),
and [explicit repair of removed references](config-schema-2.md#upgrading-bundle-references-and-configuration).
Ordinary upgrades preserve saved issues/answers and custom files, not the
usability of obsolete configuration. They never silently substitute a workflow.

The installation is `~/.trk/` or the directory selected by `TRK_HOME`. It owns
`trk.db`, `config.toml`, session files, worktrees, checks, backups and queue state.
There is no upward search. Running from a Git checkout is not a selector.

Settings resolve **built-in defaults → user manifest → optional repository
manifest**. Select a checkout with `--repo .` or `--repo PATH` when filing
or inspecting a catalog. An issue preview or launch uses its saved association.
Only the primary checkout's `.trk/config.toml` applies, even when selecting a
linked worktree. No file means inheritance; a broken file blocks operations
requiring that catalog, not global lists, history or unassociated work.

For example, a checkout can keep the user composition and set only:

```toml
schema = 2
[run]
base = "main"
verify = "cargo test"
```

Selecting a checkout **trusts its configuration**, tracked or ignored, without
registration or a prompt. Review executable settings as you would build
scripts. Inspect without running configured commands:

```sh
trk whoami                         # user catalog only
trk whoami --repo ../api
trk fields --repo ../api --verbose
trk agent check --repo ../api
trk run ID --dry-run --full        # stored checkout, if any
```

Keep identity, leases, chat-resume policy, queue settings, installation capacity,
skill paths and `[run] worktrees` in the user manifest. Repository roots may
override base, verification, type defaults, routes, bindings, compute and
launcher choices. Ordinary keys inherit independently; arrays replace, named
views inherit unspecified keys and same-name launcher profiles replace whole
records. Explicit `use` selects **one** composition instead of combining two.
Imports, templates and includes remain relative to their declaring files.

Rex is preferred only for qualifying fresh built-in installs, not required by
standard bundles or tracking. Herdr, hc, tmux and custom profiles remain selectable
for new runs; ordinary upgrades preserve existing launcher choices. Changing
`[launcher] use` affects new attempts only, never the routing of retained sessions.
Launcher operations are capability-dependent: non-driver profiles require a
nonempty `start` argv, and CLI resume/automatic wake delivery require `send` on the
claim's pinned profile. A selected available profile without a usable `start`
fails with `config_invalid`, not fallback to the next profile. Keep original
profile names and definitions for retained attempts; missing provenance or liveness
does not authorize borrowing another profile. See [launcher profiles](launchers.md)
for optional operations, driver behavior and recovery.
Omitted skill settings use `.agents/skills/trk` without links.
`[issues] default_type` selects the type with a checkout; use
`default_type_without_repository` for the no-checkout context. If omitted,
the latter reuses the former only if the type allows filing without a checkout.
Otherwise select a type explicitly. `trk fields`, CLI and editor creation, and
`trk whoami` use the same context default. See [type policies and workspace
compatibility](config-schema-2.md#effective-catalog-and-layered-activation).
Agents, types, prompts and workflows resolve through explicit manifests and imports.
Includes are bundle-local, not searched project-first or in the user directory.
Managed launches preserve the installation with `TRK_HOME`.

Issue creation and explicit type edits accept active catalog type names.
Removing a definition does not invalidate historical issue content; inspect
required answers with `trk fields --type TYPE --json`.

In schema-2 projects, interactive `trk create` and `trk edit` use one labeled
`[[fields]]` section per required field, in type order. Write multiline answers
inside each section's triple-quoted `text` value (TOML escaping applies). Saving
with missing or blank answers reopens the editor with the field names; no partial
issue changes are written. Empty the entire file or exit the editor unsuccessfully
to cancel. Reopening an issue loads its saved answers. Changing `type` reopens with
the target field list, retaining unmatched historical sections and any legacy
description until you explicitly move or remove that text. Legacy issues keep
their editable markdown description unless explicitly converted by a type change.

`trk install` writes settings and activation in the user manifest without
copying standard agents, types or prompts. `schema = 2` versions the grammar
independently of the packaged bundle identifier `builtin:standard@1`.
`trk install --minimal` writes schema and identity without activating a
composition. Declare the resources needed before launching.
`--from FILE.toml` imports the canonical manifest as `custom` and selects
`custom.compositions.local`, also without implicit standard activation.
Directory seeds are refused; supply an explicit bundle manifest.

`[run] base` selects the base branch, for example:

```toml
[run]
base = "develop"
```

When `base` is omitted, trk checks `origin/HEAD`, then the primary checkout's
current branch, then falls back to `main`. An explicit `base` takes precedence.
Gate handlers receive the accepted base in JSON `context.base`,
not a synthesized `TRK_BASE` environment variable; instruction and briefing prompt
templates can use `{{ base }}`.

Landing is bound by the selected composition and workflow, not a filename recipe.
`--bundle local` selects verified local integration; `--bundle github` selects PR
delivery. Only branch workflows receive landing.
`[run] verify` is the verification command; empty skips verification, not merging.
GitHub delivery requires installed, authenticated `gh`.
Define custom workflows and landings in an explicit manifest; see the
[schema-2 reference](config-schema-2.md).

Trusted gate context also records issue/workflow, repository, worktree, branch
and run identity separately from typed inputs. Ordinary handlers inherit the
runner environment except managed actor/run/authority variables; no shell-condition
`TRK_DIR` export is promised. Isolated script transports and result handlers instead
receive only `PATH=/usr/bin:/bin`, not tracker, home or credential variables.
The operator must separately enforce the credential-free guest boundary; see
[waiting and queue](waiting-and-queue.md#opt-in-isolated-production-observations).

| Queue setting | Default, also when omitted | Meaning |
| --- | --- | --- |
| `[queue] interval` | `"5m"` | Default interval between repeating gate checks |
| `[queue] timeout` | `"10m"` | Maximum gate-attempt duration; a gate or isolated executor may impose a lower limit |
| `[queue] max_wakes` | `5` | Maximum failed-condition wakes across a session and its automatic replacements; `0` disables failure wakes, not successful continuations |
| `[queue] start_if_gone` | `true` | When a gate requests a wake, start a tracked replacement only for a confirmed-gone local session. Set `false` to reopen instead. Does not affect `trk resume`. |
| `[queue] gc` | `true` | Automatically clean up closed-as-done resources after non-ID passes; `--no-gc` overrides it for a run/watch |
| `[queue] gc_grace` | `"1h"` | Minimum age since closure for automatic cleanup, not a deadline |

### Project-approved tags

Define the catalog in the schema-2 project's `.trk/config.toml`:

```toml
[tags]
measure-first = "Measure a focused baseline before optimizing; report before/after results."
visual-proof = '''
Verify the actual UI surface.
Capture visual evidence after the final change.
'''
```

Names must start with an ASCII lowercase letter and contain only lowercase
letters, digits, and single hyphens separating nonempty segments. Descriptions
must be nonblank strings; multiline text and surrounding whitespace are preserved.
These examples are project conventions, not built-in behavior.

`trk tag list` shows names and descriptions in stable name order; add `--json`
for an array of `{ "name": "...", "description": "..." }` objects.
An omitted `[tags]` table means an empty catalog (`[]` in JSON).
Only project definitions count: user settings and imported bundles cannot add
effective tags. Listing never evaluates descriptions as templates or commands,
assigns tags to issues, or applies their instructions implicitly.

Assign tags with `trk create --tag NAME` or `trk edit ID --add-tag NAME`.
Session briefings append a **Tag instructions** section containing only assigned
names and their literal descriptions, in name order. Agent preview, `run --dry-run --full`
and actual launches share this rendering. Definitions are resolved from project
config for each launch; edits affect the next launch, not an existing session.
A missing assigned definition prevents launch before claiming or preparing work:
restore its `[tags]` entry or remove the assignment with `trk edit ID --remove-tag NAME`.
Untagged briefings are unchanged.

Tags supplement type and project guidance; they do not grant permissions or
override the selected workflow or delivery policy. For example, a project might
define `auto-merge` to request auto-merge on an **already authorized GitHub delivery
path**. That tag grants no new merge permission and cannot replace local landing
or another selected delivery path.

### Named workers

Define installation workers in `TRK_HOME/config.toml` for global ready queries.
Define checkout workers in the primary `.trk/config.toml` for work associated
with that repository only. Use `--repo PATH` on worker commands to select the
latter. Neither scope inherits worker definitions from the other or from imports.
The optional installation-only limit below caps all workers together; omit
`[capacity]` in repository files or to use only the individual limits.

```toml
[capacity]
slots = 4

[workers.backend]
query = "type=bug priority<=P1"
slots = 2

[workers.visual]
query = "tag=visual-proof"
slots = 1
```

Both fields are required. `query` accepts ready-work filters and `@saved-view`
references; saved-view ordering and limits apply. `slots` must be a positive
integer and bounds this worker's outstanding attempts across explicit ticks and
opted-in supervision, including waiting sessions. Adding the table does not launch
work or change worker or queue enablement. Humans enable continuous admission with
`trk worker start backend` and stop new admissions with `trk worker stop backend`.
Use `trk worker stop --all` to disable all enabled workers, including
workers whose definitions were removed, without stopping sessions or waiting checks.
See [named workers](sessions.md#named-workers) for previews, durable occupancy,
supervision and interrupted-launch recovery.

The visual worker uses the shared [project-approved tag](#project-approved-tags)
`visual-proof` above, including its briefing instructions. Assign it with
`trk edit ID --add-tag visual-proof`. Tags and `@saved-view` selectors are shared
with `trk ready` and `trk run --query`; there is no worker-specific `tags` field.
Preview with `trk ready 'tag=visual-proof'`,
`trk run --query 'tag=visual-proof' --dry-run`, or
`trk worker tick visual --dry-run`. Selection is rechecked before admission:
removing the matching tag before admission excludes the issue; removing it after
launch does not release the worker slot or claim.

States, close reasons (`done`, `abandoned`), priorities and the blocker relationship
are fixed. `trk agent check` inspects declared catalog exports, including inactive
resources. `trk agent list`, `trk agent preview` and `trk run --dry-run --full` expose
the compiled configuration and its sources; there is no separate legacy preview path.

### Type guidance

Types contribute contract fragments through explicit prompt references. The selected
agent, workflow and landing contribute their own fragments. `trk run --agent NAME`
changes the agent, not the issue type's contract. Includes stay within their owning
bundle. See [prompt inputs and trust boundaries](config-schema-2.md#prompt-inputs-and-trust-boundaries).

Both built-in compositions activate eleven types, with repository changes routed
to implementer, research and plan to their respective roles, ops to operator, and
`trk_config` to its [scoped configuration role](config-schema-2.md#packaged-standard-compositions).
Only repository changes receive landing recipes. Without a repository the default
is research, and configuration work targets the user manifest, never a checkout.
Historical issue descriptions
and saved answer order remain data, never templates or new authority.

### Models and launch arguments

Select compute through `[compute] default` and difficulty bindings, using explicit
harness resources rather than `[harness] prefer` or directory profiles.
See [standard compute](standard-compute.md) for supported adapters, model/reasoning
overrides and capability checks. Custom policies must retain shell execution for
the trk CLI and writes to the selected `TRK_DIR`, even outside the worktree.
Harness tool policies are not filesystem sandboxes.

To override the model while retaining the standard OMP adapter:

```toml
[compute.profiles.project]
harness = "std.harnesses.omp"
model = "openai-codex/gpt-6.3-astra"

[compute]
default = "compute.project"
```

This example assumes `[imports] std = "builtin:standard@1"` is already declared.

Use `trk agent preview AGENT --issue ID --json` to inspect compiled instructions
and briefing, and `trk run ID --dry-run --full --json` for the selected plan without
claims, file preparation or launcher probes. Without `--full`, run output is a
compact receipt. `--print` instead claims and prepares without launching.
Keep the original named launcher profiles for retained attempts.

`[wait] chat_resume = true` is the default, including when `[wait]` is omitted.
Set `chat_resume = false` under `[wait]` in `.trk/config.toml` to require human
CLI resume instead of allowing the waiting agent to report an actual human chat
reply. This applies only to conditionless waits; condition waits always refuse CLI chat
resume, preserving the automatic `[queue] max_wakes` defense. Restoring the
original claim through either path preserves `wake_count`. See
[waiting and queue](waiting-and-queue.md#same-session-chat-resume).


There is no cross-project view: `trk list`, `trk sessions` and `trk queue run --watch` act on the
project of the working directory, so each project needs its own `trk queue run --watch`.


### Migration: waiting settings

The old `[check]` table is rejected with `config_invalid` and a migration hint;
there is no fallback. Move `interval`, `timeout`, `max_wakes`, `gc`, and `gc_grace`
to `[queue]`, move `verify` to `[run]`, and remove `[check]` entirely.
Do not copy `verify` into `[queue]`.
