## Configuration

New normal installs use [schema-2 configuration](config-schema-2.md), explicitly
importing `builtin:standard@1` and selecting its local or GitHub composition.
This chapter's filename-based resource rules describe **legacy**, unversioned
configuration. Ordinary upgrades preserve that mode; they do not migrate it.

The standard bundle follows the installed binary and may change incompatibly
between releases even while named `builtin:standard@1`; `@1` is not a content pin
or a backward-compatibility guarantee. See the schema-2 reference for
[exact public exports and required field names](config-schema-2.md#current-public-exports-and-required-filing-fields),
[prompt inputs and trust boundaries](config-schema-2.md#prompt-inputs-and-trust-boundaries),
and [explicit repair of removed references](config-schema-2.md#upgrading-bundle-references-and-configuration).
Ordinary upgrades preserve saved issues/answers and custom files, not the
usability of obsolete configuration. They never silently substitute a workflow.

Project state stays in `.trk/` at its root. A legacy installation can contain:

```
.trk/                     (found from the working directory; $TRK_DIR / --dir override it)
  .gitignore              "*": nothing here is tracked until you edit it
  trk.db                  the database
  config.toml             user, issue id prefix, leases, condition interval and timeout, worktrees,
                          launcher templates, harness profiles, saved views, project workers
  agents/*.toml           instructions, briefing, other MCP servers, harness preferences
  types/*.toml            name, description, agent routing, optional guidance
  prompts/*.j2            MiniJinja templates
  worktrees/<ID>/         git worktrees made by `trk run` ([run] worktrees)
  sessions/<uuid>/        per-session files
```

Settings resolve in order: **built-in defaults < user < project**. The optional user
directory is `$TRK_USER_DIR`, otherwise `$XDG_CONFIG_HOME/trk`, otherwise `~/.config/trk`.
It has the same configuration layout: `config.toml`, `agents/`, `types/`, and `prompts/`;
no database or session state is stored there. A missing user directory changes nothing.
`trk whoami` shows the resolved user directory.

`config.toml` merges per key: tables merge recursively, arrays and scalar values replace
the lower layer. Named `[harness.<name>]` profiles and `[views.<name>]` views therefore
inherit unspecified keys. `[workers.<name>]` is an exception: only project definitions
are used, and worker fields never inherit from user settings. Project `[user]` identity
and `[issues] prefix` take precedence; when absent they can inherit from the user
layer. Built-in defaults fill absent settings, but do not supply agent/type/template
files or harness profiles.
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
`[issues] prefix` names new issues (`<prefix>-<base32>`). Normal installation derives
it from the directory name: lowercase ASCII letters, keep only ASCII letters and
digits, then remove leading digits; use `trk` if nothing remains. For example,
`123-My_Project` becomes `myproject`. Override it with `trk install --prefix NAME`.
Changing it later only affects new issues.
`[issues] default_type` selects the type for CLI and editor creation
when no explicit type is supplied; `trk whoami` reports it. The default is `change`.
Set it to a type discovered in either layer (for example,
`default_type = "task"` with `types/task.toml`) before removing or renaming the seed type.

Agents, types, and prompts resolve by filename, **project first, then user**, without
merging file contents. Template `{% include "prompts/_rules.md.j2" %}` uses the same
search order, even when the including template comes from the other layer.
Managed launches preserve project selection with `TRK_DIR`.

Issue creation, explicit type edits and the interactive editor
accept names discovered from `types/*.toml` in both layers. A same-filename project
type shadows the user definition completely; a user-only type needs no project copy.
Unknown or empty names return `invalid_field` with accepted names in `error.allowed`
and a hint to choose one or add a definition in either layer.
Removing a definition does not invalidate existing issues' reads or unrelated edits;
explicitly setting a missing type is refused. `trk agent check` reports a configured
`default_type` missing from both layers.

In schema-2 projects, interactive `trk create` and `trk edit` use one labeled
`[[fields]]` section per required field, in type order. Write multiline answers
inside each section's triple-quoted `text` value (TOML escaping applies). Saving
with missing or blank answers reopens the editor with the field names; no partial
issue changes are written. Empty the entire file or exit the editor unsuccessfully
to cancel. Reopening an issue loads its saved answers. Changing `type` reopens with
the target field list, retaining unmatched historical sections and any legacy
description until you explicitly move or remove that text. Legacy issues keep
their editable markdown description unless explicitly converted by a type change.

New normal `trk install` writes complete project and machine settings, but uses
schema-2 imports/activation instead of copying standard agents, types and prompts.
Remove project setting keys to inherit user values. `schema = 2` versions the
grammar independently of the packaged bundle identifier `builtin:standard@1`.
For shared configuration, `trk install --minimal` writes only project identity,
issue prefix and base branch, plus database, ignore file and CLI skill. Populate
the user layer first; minimal does not implicitly import standard or delete
existing resources. `--from FILE.toml` imports the canonical manifest as `custom`
and selects `custom.compositions.local`; it also has no implicit standard.
Legacy `--from DIR` recursively copies files for compatibility. Move directory
seeds to an explicit bundle manifest to adopt composition.

`[run] base` selects the base branch, for example:

```toml
[run]
base = "develop"
landing = "merge"
```

When writing a new config, `trk install` detects the branch named by `origin/HEAD`,
then the current branch of the primary checkout, and finally falls back to `main`.
When `base` is omitted, runtime uses the same repository detection. An explicit `base`
takes precedence. Waiting conditions receive the resolved branch as `TRK_BASE`; instruction
and briefing prompt templates can use `{{ base }}`.

`[run] landing` selects `prompts/_landing.<value>.md.j2`. The seed provides `"merge"`
for verified local landing into the base branch in the primary checkout, and `"pr"`
for opening a GitHub pull request against that branch and waiting on its merge.
Legacy seeds select `"merge"` for local or `"pr"` for GitHub.
New schema-2 installs instead bind landing through `--bundle local|github`
(`--preset` is a compatibility alias). Ordinary reinstalls preserve existing config.
In legacy mode only the implementer includes the selected recipe; researchers
and operators receive tracker rules, while trk_config has its own workflow.
`[run] verify` is the verification command, and an empty value skips verification
while still merging. GitHub landing requires installed, authenticated `gh`; install
warns if it is missing.
To add another workflow, create a template such as `.trk/prompts/_landing.gitlab.md.j2`
and set `landing = "gitlab"`—no code change or edit to shared rules is needed.
`trk agent check` reports a configured landing value with no matching template.

| Queue setting | Default, also when omitted | Meaning |
| --- | --- | --- |
| `[queue] interval` | `"5m"` | Default interval between condition runs |
| `[queue] timeout` | `"10m"` | Maximum duration of one shell condition |
| `[queue] max_wakes` | `5` | Maximum failed-condition wakes per session; `0` disables automatic failure waking |
| `[queue] gc` | `true` | Automatically clean up closed-as-done resources after non-ID passes; `--no-gc` overrides it for a run/watch |
| `[queue] gc_grace` | `"1h"` | Minimum age since closure for automatic cleanup, not a deadline |

### Project-approved tags

In both legacy and schema-2 projects, define the catalog in `.trk/config.toml`:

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
names and their literal descriptions, in name order. Agent preview, `run --dry-run`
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

### Project workers

Named workers are defined only in the project's `.trk/config.toml`, not inherited
from user configuration:

```toml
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
Use `trk worker stop --all` to disable all enabled project workers, including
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

There is no schema to apply: states, the close reasons (`done`, `abandoned`), priorities and the
one blocker relationship (stored as `blocks`) are fixed. Agents and prompts are read when a session starts;
`trk agent check` validates them. `trk agent list`, `trk agent check`, and `trk run --dry-run`
report the project/user origins of agents, types and templates.

### Type guidance

Both presets install `change` (the default) and `bug`, routed to `implementer` with
issue worktrees inside Git (session directories outside Git), `research` routed to
`researcher`, `ops` routed to `operator`, and `trk_config` routed to its dedicated
agent. Research, ops and trk_config all run without worktrees.
`ops` has no guidance snippet: service-operation rules
live in the operator instructions. The operator has full shell access through
`builtin_tools = "default"` and a commented cloud/observability `[[mcp]]` example
in `agents/operator.toml`; no extra MCP servers are enabled.

`trk_config` routes to the dedicated `trk_config` agent with `worktree = false`
and `builtin_tools = "default"` (full shell). Its scope is only the project's
`.trk` configuration, not repository source, built-in presets, user settings or
other projects. It must verify the primary checkout is on `main` before editing
and pass `trk agent check --json` after its final edit before committing or closing
as done (`trk config` is not a command). Routing and rendered instructions are
checked with `trk agent preview` and, when needed, `trk run --dry-run --json`.
Only changed, already-tracked configuration is committed directly on `main`;
ignored local settings need no commit, and unrelated changes are excluded even in
the same file. The agent records validation and any commit, then closes directly,
without waiting, merging or opening a PR. Failed validation means release, not
completion. Normal installs add missing resources without replacing project
customizations, existing types/default routing or user-level files.

The built-in `bug` guidance requires reproducing first, a root-cause note, and a
regression test. A type can add task-specific instructions without another agent:

```toml
name = "bug"
description = "Fix a defect"
agent = "implementer"
guidance = """
Reproduce the defect in {{ project.name }} before changing code.
Add a regression test for the reported behavior.
Explain the root cause and verify the fix.
"""
```

`guidance` is optional inline TOML text rendered as MiniJinja with the same context
as agent instructions (see the context table below). For a reusable external snippet,
use `guidance = '{% include "prompts/_bug.md.j2" %}'` instead. Includes use the same
project-first, then user template loader. Type files resolve as whole files: a project
`types/bug.toml` replaces the user copy, including its guidance; fields do not merge.

The rendered snippet is appended automatically to agent instructions under
`## Type guidance`, including when instructions are folded into the briefing.
`trk run --agent NAME` changes the agent, not the issue's type or its guidance.
Omitting `guidance` preserves the previous prompt output without an extra heading.

Use `trk agent preview <agent> --issue ID` or `trk run ID --dry-run --json` to inspect
the rendered instructions. Preview, dry-run and `trk agent check` report guidance
provenance as `types/<name>.toml#guidance` resolved to the type file, alongside any
included templates. `trk agent check` validates guidance syntax, rendering and includes
for every actual routed type; a broken snippet is an error, not ignored.

Set the default harness preference once in either layer's `config.toml`:

```toml
[harness]
prefer = ["omp", "claude-code"]
```

Agents inherit this list unless their own `[harness] prefer` is present. An explicit
`prefer = []` disables the inherited ordering; `--harness` overrides selection.
Seed agents inherit the preference from the project config rather than repeating it.

New built-in configs detect commands on PATH and keep installed harnesses in this
order: `omp`, `claude-code` (`claude`), `codex`, `opencode`, `pi`. Install reports both
launcher and harness detection and warns if either list is empty. All harness profiles
remain available for explicit selection. Later installs preserve existing configs and
preferences unless `--force` is given; `--from` sources and `--minimal` shared-config
installs do not filter preferences.

Agents can choose models and add arguments without duplicating harness profiles:

```toml
# .trk/agents/implementer.toml
[harness]
prefer = ["omp", "claude-code"]
model = { omp = "provider/implementer-model", claude-code = "implementer-model" }
args = { omp = ["--thinking", "high"] }
```

`harness.model` also accepts a string, applying it to every harness. A missing entry
in a model table falls back to the profile default. `harness.args` is a table of
harness names to argument lists; only the selected harness's list is used.

Shipped agents use `builtin_tools = "default"`; shipped profiles no longer include
read-only/none levels that prevent CLI access. Custom policies must allow shell
execution and writes to the selected `TRK_DIR`, including when it is outside the
worktree. Remove old selections or define an explicit compatible custom level.

Agent `harness.builtin_tools` levels are open-ended: `default` is reserved and adds
no restriction arguments; any other name (for example `no-network` or `plan-only`)
must be defined by at least one profile's `builtin_tools.<level>` argument list.
An empty list explicitly declares support without extra arguments.
`trk agent check` reports undefined levels with the available names and warns
when a preferred harness lacks a level. `trk run` refuses to launch when the
selected profile lacks it, including explicit `--harness` selections; it no
longer silently launches unrestricted. Define the level's enforcement flags in
that profile or select a profile that supports it.

### Claude Code permissions

The seed uses `--permission-mode dontAsk` with `--allowedTools` for Bash, Edit,
Write and NotebookEdit. Other
operations that need approval are denied rather than prompting; extra agent MCP
servers are not automatically approved. This avoids depending on the user's
permission mode or a model-specific auto classifier, without using
`--dangerously-skip-permissions`.

This is still broad authority: Bash can execute arbitrary programs with your
account's access. On the verified Claude Code version, `dontAsk` also skips the
first-use workspace trust dialog. Launch only in repositories you trust; use an
isolated environment for untrusted code. Narrow the Bash allow rules in your
project profile if its commands can be enumerated, accepting that other commands
will be denied. Existing installations keep their profile; copy the Claude Code
section from `seed/config.toml` to adopt these changes.

Tracker access requires shell execution for `trk`. Built-in tool levels constrain
the harness, not issue ownership; they are not filesystem sandboxes. A level that
removes shell execution cannot perform the tracker lifecycle. Choose a profile
that permits the CLI for managed work. Additional MCP servers remain separately
configured and are not automatically approved.

### Models and launch arguments

To change only the model, keep the seeded profile's launch arguments and files:

```toml
# .trk/config.toml
[harness.omp]
model = "openai/gpt-4.1"
```

Tables merge, so this override retains the seeded `model_args`, `args` and `files`.
Arrays replace rather than append: preserve instruction/briefing delivery and any
custom unrelated MCP registration when replacing `args`. No trk MCP registration
or plugin is needed for tracker access.

`model` is optional; `model_args` defaults to an empty list and is inserted only
when a model resolves. Set `model_args` to the harness's model-selection flags.
All seeded profiles provide it; only omp sets a default model.
`{{ model }}` expands to the resolved model (or an empty string if unset) in profile
arguments, environment and files, and agent arguments.
Standalone `args` elements `{builtin_tools_args}`, `{model_args}`, and `{agent_args}`
expand in place to zero or more argv entries. Place them before a subcommand or
after `--` as the harness requires.
Each group without a marker goes before the first argument
using `briefing`, or at the end when none does. Unmarked groups retain the order
of built-in tool restrictions, model arguments, then agent arguments.
Arguments remain separate argv entries; they are not shell-split.

`trk run --dry-run --json` includes the resolved `model` (or null) and `argv`.
`trk agent list` shows effective models per profile; its JSON includes the agent's
configured `model`, effective `models` by harness (null means harness default),
and extra `args`.

Agent instructions, type guidance and briefings are MiniJinja templates with the same
context in `trk run` and `trk agent preview`:

| Variable | Value |
| --- | --- |
| `issue` | Issue object, including blockers and derived fields; briefings also include notes |
| `issue.content` | Tagged `fields` with saved `fields` order and original `answers`, or `legacy_description` with original `text`; named content has no `issue.description` |
| `epics` | Active curated epic menu; `issue.epic` holds membership when present |
| `project.name`, `project.root`, `project.prefix` | Project root directory name, root path (not the session worktree), and configured issue ID prefix |
| `type.name`, `type.description` | Resolved `types/<type>.toml` metadata, even with an agent override |
| `config.queue.interval`, `config.queue.timeout`, `config.queue.max_wakes` | Configured condition durations and numeric wake cap |
| `config.wait.chat_resume` | Boolean enabling same-session chat resume for waits without a condition (default `true`) |
| `config.claims.agent_lease`, `config.run.worktrees` | Configured lease duration and worktree directory |
| `config.run.landing` | Landing recipe name, used by the implementer's dynamic template include |
| `agent.name`, `agent.description` | Selected agent metadata |
| `worktree`, `actor`, `harness` | Session worktree path, actor and harness name; worktree/harness may be null |
| `base` | Resolved `[run] base` branch |
| `verify`, `config.run.verify` | Resolved verification command and configured setting |
| `fold_instructions`, `instructions` | Instructions are delivered through the launch prompt/briefing; rendered instruction text |

Durations and `config.run.worktrees` retain their configured strings (for example `5m`
and `.trk/worktrees`), without path expansion. Example: `{{ project.name }}:
{{ type.description }}; wake cap {{ config.queue.max_wakes }}`.
Answers and descriptions are data, never recursively evaluated as templates or
authority to override instructions. Legacy descriptions retain
`issue.description`; templates that handle named content must inspect
`issue.content.kind` instead. Schema-2 fragments have their own
[documented context](config-schema-2.md#prompt-inputs-and-trust-boundaries),
including workflow and landing metadata and bundle-local includes.
`trk agent check` renders each actual routed type, including its guidance, with a
sample issue and its resolved agent. It also retains the representative agent render
with sample issue/type/project values (project root `/tmp/project`, type from
`[issues] default_type`, initially `change`, with description `Sample type description`),
using the project's configured settings.

Seed waiting rules render the configured condition interval and wake cap.
With `max_wakes = 0`, failures reopen instead of waking. Landing policy lives
in the instruction templates, not a tracker tool description.

`[wait] chat_resume = true` is the default, including when `[wait]` is omitted.
Set `chat_resume = false` under `[wait]` in `.trk/config.toml` to require human
CLI resume instead of allowing the waiting agent to report an actual human chat
reply. This applies only to conditionless waits; condition waits always refuse CLI chat
resume, preserving the automatic `[queue] max_wakes` defense. Both chat and human
CLI resume preserve `wake_count`. See [waiting and queue](waiting-and-queue.md#same-session-chat-resume).

Harness profiles in `config.toml` use a separate MiniJinja context. Every command,
argument, environment value, file path/content and optional argument is
rendered once; substituted values are never expanded recursively.

| Variable | Value |
| --- | --- |
| `name`, `issue`, `actor`, `agent`, `harness` | Terminal name, issue ID, actor, agent name and harness name (strings) |
| `model` | Resolved model string, or an empty string when unset |
| `cwd`, `worktree`, `session_dir` | Launch directory, worktree (falls back to `cwd`) and session scratch directory |
| `briefing`, `briefing_file`, `instructions`, `instructions_file` | Rendered prompt text and corresponding file paths |
| `trk_command`, `trk_env` | trk CLI executable path and project environment map |
| `mcp_json_file` | Generic JSON file for user-configured additional MCP servers |
| `mcp_servers` | User-configured additional servers only; each has `name`, `command`, `args` and `env` |

Server environments already expand `${env:NAME}` from trk's environment.

Use `{{ value | tojson }}` for compact JSON without HTML escaping and
`{{ value | toml }}` for inline TOML (quoted strings, comma-space-separated arrays,
and tables such as `{key = value}`). MiniJinja loops, expressions and built-in
`map`/`join` filters let each profile define its MCP dialect in configuration;
`mcp_json_file` always points to the generic pretty JSON, not a harness dialect.
The seed profiles include generic MCP and OpenCode examples.

The Codex seed emits individual overrides for every agent `[[mcp]]`
server, without replacing other servers configured in Codex. `args_json` renders
a JSON array of strings prepended to the static `args`; this allows loops to
generate a variable number of flags without shell splitting:

```toml
[harness.codex]
command = "codex"
args_json = '''[
{% for server in mcp_servers %}
{% if not loop.first %},{% endif %}
{% for field in ["command", "args", "env"] %}
{% if not loop.first %},{% endif %}
"-c", {{ ("mcp_servers." ~ server.name ~ "." ~ field ~ "=" ~ (server[field] | toml)) | tojson }}
{% endfor %}
{% endfor %}
]'''
args = ["{builtin_tools_args}", "{model_args}", "{agent_args}", "{{ briefing }}"]
model_args = ["--model", "{{ model }}"]
# Optional custom levels must retain shell execution and TRK_DIR writes.
```

`trk install` reports `config.toml` in `differ` when its harness profiles differ
from the seed, ignoring project identity and formatting. Existing config is kept
unless `--force` is explicitly requested; copy the profile above to update Codex
without replacing project settings.

Launcher templates retain their existing single-brace syntax.

There is no cross-project view: `trk list`, `trk sessions` and `trk queue run --watch` act on the
project of the working directory, so each project needs its own `trk queue run --watch`.


### Migration: waiting settings

The old `[check]` table is rejected with `config_invalid` and a migration hint;
there is no fallback. Move `interval`, `timeout`, `max_wakes`, `gc`, and `gc_grace`
to `[queue]`, move `verify` to `[run]`, and remove `[check]` entirely.
Do not copy `verify` into `[queue]`.
