# Standard compute adapters

[`bundles/standard/compute.toml`](https://github.com/rodrigosetti/trk/blob/main/bundles/standard/compute.toml)
is the distributable schema-2 submanifest. It exports resources; importing it does
not activate a composition. The packaged `builtin:standard@1` API re-exports these
resources; both local/GitHub compositions share the difficulty bindings below.
The user manifest (`~/.trk/config.toml`, or `config.toml` in `TRK_HOME`) and
optional primary checkout `.trk/config.toml` each require `schema = 2`.
The shared compiler uses the issue's stored association, not the current
directory. No repository is needed to select compute or run independent work.

## Sizing and concrete bindings

The canonical profiles use OMP: `light` for bounded routine work, `normal` for
ordinary work, `deep` for complex reasoning/investigation. The declared default is
`normal`, including when an estimate is absent. Both standard compositions bind
`small` → `light`, `standard` → `normal`, `hard` → `deep`. Unset and explicit
`standard` select the same compute but remain distinct issue/launch inputs; no
estimate is inferred or stored. Priority, tags, roles, tools and landing do not
participate. Light is not an operator role or permission downgrade; deep grants
no extra authority. Operational authorization requirements remain unchanged.

On a fresh, non-guided built-in install, trk sets `[compute] default` in
the user manifest for the first detected harness: OMP, Claude Code, Codex,
OpenCode, then Pi. OpenCode gets a model-only `compute.installed` profile.
Without a detected harness the composition default remains. This changes
**only the default**, not the explicit difficulty bindings: even `standard`
can select a different harness from an unset estimate after an override.
Choose a launcher separately; see [launcher profiles](launchers.md).

| Adapter | Exported profiles (light / normal / deep) | Models (light / normal / deep) | Reasoning translation |
| --- | --- | --- | --- |
| `omp` | `light` / `normal` / `deep` | `openai-codex/gpt-6.2-sol` / `openai-codex/gpt-6.2-sol` / `openai-codex/gpt-6.3-astra` | `--thinking low` / `medium` / `high` |
| `codex` | `light_codex` / `normal_codex` / `deep_codex` | `gpt-6.2-sol` / `gpt-6.2-sol` / `gpt-6.3-astra` | `-c model_reasoning_effort="low"` / `"medium"` / `"high"` |
| `claude-code` | `light_claude` / `normal_claude` / `deep_claude` | `claude-sonnet-4-6` / `claude-sonnet-4-6` / `claude-opus-4-6` | `--effort low` / `medium` / `high` |
| `pi` | `light_pi` / `normal_pi` / `deep_pi` | Same provider-qualified IDs as OMP | `--thinking low` / `medium` / `high` |
| `opencode` | No standard tier binding | Model-only: `openai/gpt-6-luna`, `openai/gpt-6.1-sol`, `openai/gpt-6-astra` | No declared explicit reasoning support for this interactive adapter |

OMP, Codex and Pi declare low/medium/high/xhigh for their tier models and retain
the same levels for explicit `gpt-6-luna`, `gpt-6.1-sol`, and `gpt-6-astra` selections
(provider-qualified for OMP and Pi). Claude's adapter declares only low/medium/high
for its two models. No adapter here declares `none` or `minimal`; these requests
fail, not fall back to a default.
OpenCode stays an interactive, launcher-send adapter: it does not borrow flags from
`opencode run`, or pretend that an omitted variant enforces the requested effort.
It can serve a custom compute profile with **no reasoning requirement**, but cannot
replace a standard tier while preserving that tier's required reasoning.

Executable names, provider/model IDs and session-relative paths are portable;
there are no hostnames, usernames, credentials or absolute machine paths. OMP must
be installed for the canonical bindings. A different installed harness requires
an explicit compatible binding, not an invisible fallback. Provider authentication,
account entitlement and model catalog availability remain deployment prerequisites.
No adapter downloads models or changes credentials.

## Overrides and capability checks

A compute override changes neither agent instructions/tools/integrations nor
workflow/landing. For example, a manifest importing this file as `cpu` can explicitly
select `cpu.compute.normal_codex`. A custom profile can extend a public profile and
replace its harness/model/reasoning. Changing harness does not translate model IDs:
an OMP-to-Codex override must also select Codex's unqualified model spelling.

`Harness.models` declares exact model IDs and their supported reasoning levels.
`trk_agent::harness::validate_binding` checks the **final** adapter, model,
reasoning, tool mode and integration transports without running a command. Run-plan
compilation must invoke it after overrides and preserve the selected values in
provenance. A reasoning request needs both a nonempty adapter argv translation
and the selected model's declared capability. Unknown models, unsupported levels,
restricted policies and unsupported transports fail explicitly. Do not clear
reasoning or broaden tools to make a binding pass. To support another model,
explicitly extend the adapter and replace the whole `models` map with a verified
matrix; merely overriding `--model` does not certify reasoning compatibility.

User and then repository `[compute.by_difficulty]` entries replace only the
named mappings. `[compute] default` replaces the selection for an absent or
unmapped estimate. For example, to use Codex for every tier in one checkout,
keep the user composition and put this in the primary checkout's optional
`.trk/config.toml`. Declare `std` here even if the user manifest imports it.

```toml
schema = 2

[imports]
std = "builtin:standard@1"

[compute]
default = "std.compute.normal_codex"

[compute.by_difficulty]
small = "std.compute.light_codex"
standard = "std.compute.normal_codex"
hard = "std.compute.deep_codex"
```

To change only `hard`, omit the `[compute]` default and the other two
difficulty entries. Run `trk agent check --repo PATH` for the checkout and
`trk agent check` for the user catalog. Choosing a checkout trusts its
configuration without registration; neither check runs configured commands.

`trk run ID --dry-run --full`, issue-specific `trk agent preview`, and `trk agent check`
use the same compiler as launch. Plans expose `difficulty` (null when absent),
`provenance.compute_selection` (mapping/default origin and replacement chain),
`provenance.overrides`, and the actual `compute`, `harness`, `model`, `reasoning`
and `execution.argv`. Compatible `--harness`/`--model` flags use the same final
capability checks. Without `--full`, run receipts summarize the selection without
provenance or argv. `trk show ID --verbose --json` launch history and
`trk log ID --json` retain claim-linked, append-only snapshots.
Later issue/config edits select later runs;
they never retune an existing session or rewrite its recorded selection.

All five adapters declare only `tool_policy.unrestricted`, matching the seeded
capability limit. `allow`, `deny` and `none` fail; these adapters do not claim to
implement read-only reviewer restrictions. Unrestricted means no additional tool
restriction imposed by trk, not bypassing harness/user approvals or an OS sandbox.
Shell execution still permits writes and tracker access. The compiler must also
check lifecycle access for custom policies; capability keys alone are not a sandbox.

## Invocation, integrations and delivery

All adapters declare stdio integrations only. HTTP fails rather than disappearing.
Templates receive the existing structured `mcp_servers` list and render once:

- OMP: session plugin `.mcp.json` via `--plugin-dir`; user config remains available.
- Claude: `--mcp-config`, managed environment via `--settings`, explicit built-in
  approvals and `dontAsk`; MCP tools are not pre-approved. In the verified version
  `dontAsk` also skips workspace trust: use only trusted repositories.
  The briefing follows `--`.
- Codex: repeated `-c mcp_servers.<name>.<field>=<TOML>` overrides; adds only
  the installation (`TRK_HOME`) as an extra writable directory with `--add-dir`.
  It sets the managed environment via `shell_environment_policy.set` without
  bypassing sandbox or approval policy. Briefing follows `--`.
- OpenCode: `OPENCODE_CONFIG_CONTENT` with local MCP entries; briefing is sent by
  the selected launcher's send operation, not passed as a positional project path.
- Pi: a session-local `--extension` registers configured MCP servers through
  `registerMcpServer`. Merely writing a session `mcp.json` does not load it. This
  preserves the user's config/auth directory instead of setting `PI_CODING_AGENT_DIR`.

Preserve the managed `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID` through shell
and directory changes. The actual working directory may be a primary checkout,
issue worktree or per-session scratch. The launcher, supervisor, briefing and
instruction files and shared CLI skill handle delivery. Compute resources
contain no merge/PR policy; branch delivery remains workflow-owned.

## Assigned-issue UI in OMP

The standard bundle's OMP adapter ships a read-only TypeScript extension and
loads its session-local `trk-issue.ts` through `--extension` (OMP also accepts
`-e`). A normal `trk install` followed by an OMP-backed `trk run ID` loads it
without a package install, profile edit or per-run flag. The source lives in
`harnesses.omp.files` in `bundles/standard/compute.toml`, alongside the existing
MCP file template, and is embedded in the trk binary. No user-global OMP settings
are modified. Custom harness definitions and other harnesses are not rewritten.
The UI requires interactive OMP; verified with 19.4.9.

To opt out, define a named profile in a manifest importing the standard bundle
as `std`. Omit only the UI extension flag:

```toml
[harnesses.omp-no-issue-ui]
extends = "std.harnesses.omp"
args = ["--plugin-dir", "{{ session_dir }}/trk", "{tool_policy_args}", "{model_args}", "{reasoning_args}", "--", "{{ briefing }}"]
```

Select it with `trk run ID --harness harnesses.omp-no-issue-ui --json`, or bind a
custom compute profile to it for a persistent choice. Keep the plugin directory
and inherited `files`: existing MCP registration is independent of this UI.
OMP's `--no-extensions` does not disable an explicitly loaded `--extension`;
omit the adapter's UI flag instead. Installations using the standard bundle
get this default with the updated trk binary; independently authored/vendored
harness definitions remain their owner's responsibility.

The widget shows assigned ID, state, repository label (or **No repository**), first stored link label (or its URL),
`+N` remaining links, then title. Narrow terminals clip the title before the ID.
`/trk` refreshes and opens read-only details: title, checkout path, wait reason,
links, description or answers, and notes. Use ↑/↓ (or j/k) to scroll. Press `#`
to cycle through mentions, Enter to follow one, and Esc to go back. A failed
lookup keeps the current issue open. `q` closes the viewer. Following a mention
does not change the assignment or widget. Labels and detail
URLs use terminal OSC 8 hyperlinks to the exact stored URL, without URL parsing.
Cmd-click in Rex on macOS; other terminals use their configured hyperlink gesture
(often Ctrl-click). The extension never fetches links. Without OSC 8 support,
open `/trk` and copy the full displayed URL into a browser or appropriate app.

Lookups run at startup, conversation switches, after an agent turn, and on `/trk`;
there is no polling. Links added after launch appear on the next refresh.
Only `trk show ID --json` (with `--mentions` for details) is executed, using
the pinned trk executable and managed identity. IDs are exact strings, including
leading zeros. No assigned `TRK_ISSUE` means no widget, command registration
or lookup. A failed/timed-out lookup clears old
state and links but retains the assigned ID; `/trk` reports the failure.
Noninteractive sessions do not query the tracker or write UI.

Run the extension's isolated behavior checks with Node.js 24+ and Python 3.11+:
`node --test extensions/omp/trk.test.ts`.

## Evidence and limits

Interfaces inspected: OMP 19.4.1, Claude Code 2.1.335, Codex CLI 0.172.0,
OpenCode 1.18.23, Pi 1.5.2 (`--help`). Model/effort sources:
[OpenAI models](https://learn.chatgpt.com/docs/models),
[Claude effort](https://platform.claude.com/docs/en/build-with-claude/effort),
[Pi CLI](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/cli.md),
[Pi MCP extensions](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md#add-servers-from-extensions),
[OpenCode variants](https://opencode.ai/docs/models/#variants).
OMP's model catalog confirms low/medium/high/xhigh for both current tier models.

Conformance tests resolve inherited profile values, check capabilities, and render
representative argv, MCP payloads and literal briefings with the existing renderer.
They do not claim authenticated provider inference. Pi can clamp unsupported
thinking levels; the explicit matrix prevents requesting undeclared levels before
invoking it.
