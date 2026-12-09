# Standard compute adapters

[`bundles/standard/compute.toml`](https://github.com/rodrigosetti/trk/blob/main/bundles/standard/compute.toml)
is the distributable schema-2 submanifest. It exports resources; importing it does
not activate a composition. The packaged `builtin:standard@1` API re-exports these
resources; both local/GitHub compositions share the difficulty bindings below.
Project configuration explicitly declares `schema = 2`; the shared compiler
selects these resources for preview and launch. New built-in installs select
compute for the first detected harness. Supported launcher backends remain available.

## Sizing and concrete bindings

The canonical profiles use OMP: `light` for bounded routine work, `normal` for
ordinary work, `deep` for complex reasoning/investigation. The declared default is
`normal`, including when an estimate is absent. Both standard compositions bind
`small` → `light`, `standard` → `normal`, `hard` → `deep`. Unset and explicit
`standard` select the same compute but remain distinct issue/launch inputs; no
estimate is inferred or stored. Priority, tags, roles, tools and landing do not
participate. Light is not an operator role or permission downgrade; deep grants
no extra authority. Operational authorization requirements remain unchanged.

| Adapter | Exported profiles (light / normal / deep) | Models (light / normal / deep) | Reasoning translation |
| --- | --- | --- | --- |
| `omp` | `light` / `normal` / `deep` | `openai-codex/gpt-6-luna` / `openai-codex/gpt-6.1-sol` / `openai-codex/gpt-6-astra` | `--thinking low` / `medium` / `high` |
| `codex` | `light_codex` / `normal_codex` / `deep_codex` | `gpt-6-luna` / `gpt-6.1-sol` / `gpt-6-astra` | `-c model_reasoning_effort="low"` / `"medium"` / `"high"` |
| `claude-code` | `light_claude` / `normal_claude` / `deep_claude` | `claude-sonnet-4-6` / `claude-sonnet-4-6` / `claude-opus-4-6` | `--effort low` / `medium` / `high` |
| `pi` | `light_pi` / `normal_pi` / `deep_pi` | Same provider-qualified IDs as OMP | `--thinking low` / `medium` / `high` |
| `opencode` | No standard tier binding | Model-only: `openai/gpt-6-luna`, `openai/gpt-6.1-sol`, `openai/gpt-6-astra` | No declared explicit reasoning support for this interactive adapter |

OMP, Codex and Pi also declare `xhigh` for these exact models. Claude's adapter
conservatively declares only low/medium/high for its two models. No adapter here
declares `none` or `minimal`; these requests fail, not fall back to a default.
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
workflow/landing. For example, a project importing this file as `cpu` can explicitly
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

Project `[compute.by_difficulty]` entries replace only the named mappings;
`[compute] default` replaces the selection for an absent estimate (or an unmapped
estimate). For example, with `std = "builtin:standard@1"` imported:

```toml
[compute.by_difficulty]
hard = "std.compute.deep_codex"
```

`trk run ID --dry-run`, issue-specific `trk agent preview`, and `trk agent check`
use the same compiler as launch. Plans expose `difficulty` (null when absent),
`provenance.compute_selection` (mapping/default origin and replacement chain),
`provenance.overrides`, and the actual `compute`, `harness`, `model`, `reasoning`
and `execution.argv`. Compatible `--harness`/`--model` flags use the same final
capability checks. `trk show ID` launch history and `trk log ID --json` retain
claim-linked, append-only snapshots. Later issue/config edits select later runs;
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
- Claude: `--mcp-config`, explicit built-in approvals and `dontAsk`; MCP tools are
  not pre-approved. In the verified version `dontAsk` also skips workspace trust:
  use only trusted repositories. The briefing follows `--`.
- Codex: repeated `-c mcp_servers.<name>.<field>=<TOML>` overrides; adds only
  `TRK_DIR` as a writable directory with `--add-dir`, without bypassing sandbox or
  approval policy. Briefing follows `--`.
- OpenCode: `OPENCODE_CONFIG_CONTENT` with local MCP entries; briefing is sent by
  the selected launcher's send operation, not passed as a positional project path.
- Pi: a session-local `--extension` registers configured MCP servers through
  `registerMcpServer`. Merely writing a session `mcp.json` does not load it. This
  preserves the user's config/auth directory instead of setting `PI_CODING_AGENT_DIR`.

The existing launcher sends/retries, tracker environment/attribution, supervisor,
briefing/instructions files and CLI skill remain the delivery mechanism. These
resources contain no merge/PR policy; branch delivery remains workflow-owned.

## Evidence and limits

Interfaces inspected: OMP 19.4.1, Claude Code 2.1.335, Codex CLI 0.172.0,
OpenCode 1.18.23, Pi 1.5.2 (`--help`). Model/effort sources:
[OpenAI models](https://learn.chatgpt.com/docs/models),
[Claude effort](https://platform.claude.com/docs/en/build-with-claude/effort),
[Pi CLI](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/cli.md),
[Pi MCP extensions](https://github.com/earendil-works/pi/blob/main/packages/coding-agent/docs/mcp.md#add-servers-from-extensions),
[OpenCode variants](https://opencode.ai/docs/models/#variants).
OMP's model catalog confirms low/medium/high/xhigh for the three OpenAI IDs.

Conformance tests resolve inherited profile values, check capabilities, and render
representative argv, MCP payloads and literal briefings with the existing renderer.
They do not claim authenticated provider inference. Pi can clamp unsupported
thinking levels; the explicit matrix prevents requesting undeclared levels before
invoking it.
