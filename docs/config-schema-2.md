# Configuration schema 2

Explicit `schema = 2` is required for both user and repository manifests.
The catalog and shared run-plan compiler are the only runtime path. Unversioned
and unsupported configurations are refused without writes; installation is not migration.
The [machine-readable JSON Schema](schema/config-v2.schema.json) describes the
same typed model, applied to the TOML document's data representation.

The user manifest is `~/.trk/config.toml` unless `TRK_HOME` selects a
different installation. The only optional layer is `.trk/config.toml` in
the primary checkout of an explicitly selected or stored repository. Neither
the current directory nor a linked worktree's copy selects configuration.
See [configuration](configuration.md) for the lookup and trust rules.

## Versions and strictness

Every schema-2 manifest requires the integer `schema = 2`. This is the configuration
grammar version, independent of CLI JSON output and SQLite/database versions.
`builtin:standard@1` identifies the packaged standard bundle API, not configuration
schema 1 or immutable contents. The bundle follows the installed binary; its `@`
identifier is separate from application SemVer. Missing or unsupported `schema`
is an error, never a request to infer legacy grammar.

Unknown fields, wrong value types, invalid enum values, malformed names and
wrong-kind references are errors. All records are strict, including nested and
variant records. Only the explicitly named maps below accept dynamic keys; these
are typed maps, not arbitrary TOML configuration trees. Resource names, public
export names and import aliases match `[A-Za-z_][A-Za-z0-9_-]*`.

Except where marked required, fields can be omitted. Omission is not an effective
runtime default. In particular, optional scalar settings preserve whether the
author supplied a value.

## Manifest, imports and activation

Top-level fields are `schema`, `use`, `imports`, `exports`, `compositions`, `types`,
`agents`, `prompts`, `workflows`, `landings`, `gates`, `gate_execution`,
`gate_executors`, `harnesses`, `compute`, `bindings`, `routes`, and the
settings tables listed below. Resource definitions other than `compute` are
maps keyed by resource name. `gate_execution` is keyed by gate reference.

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"
```

New `trk install` writes this activation alongside ordinary settings in the
user manifest; it does not copy standard agents, types or prompts.
`--bundle github` selects `std.compositions.github`; `--bundle local` is the
default. `--list-bundles` lists choices without installing.

`trk install --from /path/to/bundle.toml` records the canonical absolute manifest
path in `[imports] custom` and selects `custom.compositions.local`. The manifest
must export that composition. Custom-only installs never implicitly import
standard; declare any standard dependency explicitly in the custom bundle.
`--from DIR` is refused: supply an explicit manifest file, not an implicitly
discovered directory bundle. `--minimal` writes schema 2 with identity
settings without implicitly activating standard.
Repeating installation preserves the existing manifest. Neither installation
nor a binary upgrade imports old project trackers or translates legacy grammar.

`imports` maps aliases to explicit `.toml` paths or `builtin:<name>@<positive API
version>`. API versions have no leading zero. Paths may be relative or absolute;
there is no URL fetch, environment or shell expansion, globbing, executable hook,
or directory discovery. Control characters and `: ~ $ * ? [ ] { }`,
backticks and backslashes are disallowed in file import paths; spaces are allowed.

The resolver contract anchors relative imports to the declaring manifest, nested
imports to their own declaring manifests, and prompt files/includes to their
owning bundle. Parsing does not read any of these files.

### Import graph and resource identity

The library's `config_v2::graph::ImportGraph` loads an explicitly selected absolute
entry path and validates its import graph and typed exports.
`config_v2::catalog::Catalog::resolve` then resolves activation, inheritance,
routes and ordinary settings without launching.

Filesystem manifest identity is its **canonical absolute path**, resolving symlinks.
Nested relative imports are anchored at that canonical file's directory, not the
symlink's directory. Two aliases or symlink spellings of the same file share an
identity; cycles report the full declaring chain, including alias spellings.
No import consults process cwd, issue worktrees, user resources or ancestor paths.
Absolute imports and explicit `..` imports are allowed for filesystem manifests.

Embedded bundle APIs are supplied explicitly through `ResourceProvider`, with an
exact identifier, bundle version, installed-binary identity, manifest and named
resource tree. `config_v2::resources::BuiltinResources` provides the packaged
`builtin:standard@1` tree, including all manifests and prompt/include resources.
It reads no checkout files and requires no network access. Missing API lines,
including `builtin:standard@2`, fail without selecting another version. Nested
embedded imports remain inside that tree; they cannot import filesystem paths.
Graph tests can supply a small resource tree without requiring the standard bundle.

Prompt files and template includes are anchored at the owning manifest's directory.
They must be explicit relative paths, with no expansion syntax or escape outside
the filesystem manifest's directory or embedded tree (including filesystem symlinks).
Embedded lookups never fall back to local files. A vendored manifest imported by path uses its own files,
not resources from an embedded bundle with a similar name.

Resolution retains the defining bundle/kind/name, referring source span, import
hops and every public re-export declaration. References inside a resolved public
resource are resolved in its **defining bundle**, so private dependencies remain
usable internally without exposing transitive names to the consumer.

**Imports expose names; `use` activates one composition.** Importing standard alone
does not activate routes, install tools, apply settings, or select compute. Omit
`use` for a bundle or a fully custom user configuration; an import-only user
manifest can parse without being a complete launch configuration. In a
repository manifest, omitting `use` retains the user composition. A local
`use` is also valid, for example `use = "compositions.review"`.

### Packaged standard compositions

`std.compositions.local` and `std.compositions.github` default to `research`
without a repository and `change` with one. Research still requires `question`
and `scope`; requesting a change without `--repo PATH` fails even inside Git.
Importing alone selects neither default. Override them with `[issues]`
`default_type_without_repository` and `default_type`, respectively.
Both activate `change`, `feature`, `bug`, `refactor`, `optimization`, `performance`,
`cleanup`, `research`, `plan`, `ops`, and `trk_config`. The first seven require
Git and route to `implementer` with the `repository_change` issue-worktree/branch
workflow. The last four work with or without Git. Research and plan use their
respective roles with `notes`; ops uses `operator` / `service_operation`.
These workflows use the primary checkout or isolated session scratch.
`notes`, `service_operation` and `repository_change` support `timer` and
[`blockers-satisfied`](waiting-and-queue.md#resume-after-blockers-finish)
prerequisites. The standard configuration workflow has no gates.

Only branch landing differs: local integrates the current base and verifies the
combined result in the issue worktree before a serialized, guarded fast-forward;
GitHub creates/links a PR and waits for merge, surfacing conflicts, failed head
checks and closure without merge. PR tracking grants no authority to merge.
Non-branch workflows receive neither recipe. Operations require a note before each
state change, verification afterwards and explicit in-session human authorization
before destructive or irreversible actions.

`trk_config` uses the dedicated role and `project_configuration` workflow.
The `tracker_configuration` workspace supplies one absolute manifest path.
The association determines the target, not a filing answer, role override or cwd:

- **User:** work from session scratch. Never commit user settings. Check the user
  catalog and every accessible affected repository catalog, including overrides.
- **Repository:** edit only the repository manifest. Never substitute a user edit
  for a missing override. Verify the primary checkout and configured base before
  writing and again before committing. After validation, commit only your changes
  to already tracked configuration, never untracked or ignored settings.

Neither scope grants writes to the containing directory, imports, other checkouts,
source, database or runtime state. After the final edit, run `trk agent check`
for each applicable context and inspect representative agent previews and full
dry-run plans. Record checks, limitations and unavailable contexts with reasons.
Failed checks or insufficient evidence block completion. Close directly after
validation; there is no branch landing.

Both compositions share `small` → `std.compute.light`, `standard` →
`std.compute.normal`, `hard` → `std.compute.deep`, with `std.compute.normal` as
the default when difficulty is unset. Selecting that default does not persist
`standard`. The exact public exports shipped today are listed below. Private
manifest/template paths are not API names.

`review` is exported but inactive. It requires Git even when routed to notes.
`pr` is an example custom type, not a built-in. To opt into revision-scoped
findings without adding a branch or approval gate:

```toml
[routes.review]
type = "std.types.review"
agent = "std.agents.reviewer"
workflow = "std.workflows.notes"
```

A custom user configuration may use the same explicit route and select
`[compute] default = "std.compute.normal"` without `use`; no other standard routes
activate when this is the only root. Existing unversioned manifests must be
explicitly converted before use. Bundle updates can change required fields, exports,
prompt inputs, authority and completion meaning within `@1`; review before upgrading.

### Current public exports and required filing fields

With the import alias `std`, use `std.<kind>.<name>`. The packaged
[`bundle.toml`](https://github.com/rodrigosetti/trk/blob/main/bundles/standard/bundle.toml)
exports exactly these names; private submanifest exports are not additional
root-bundle exports.

| Kind | Public names |
| --- | --- |
| `compositions` | `local`, `github` |
| `types` | `change`, `feature`, `bug`, `refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`, `trk_config`, `review` |
| `agents` | `implementer`, `researcher`, `planner`, `operator`, `trk_config`, `reviewer` |
| `compute` | `light`, `normal`, `deep`, `light_codex`, `normal_codex`, `deep_codex`, `light_claude`, `normal_claude`, `deep_claude`, `light_pi`, `normal_pi`, `deep_pi` |
| `harnesses` | `omp`, `claude-code`, `codex`, `opencode`, `pi` |
| `workflows` | `repository_change`, `notes`, `service_operation`, `project_configuration` |
| `landings` | `local_merge`, `github_pr` |
| `gates` | `pr-merged`, `local-merged`, `timer`, `blockers-satisfied`, `production-check` |
| `prompts` | `change_contract`, `feature_contract`, `bug_contract`, `refactor_contract`, `optimization_contract`, `performance_contract`, `cleanup_contract`, `research_contract`, `plan_contract`, `ops_contract`, `trk_config_contract`, `review_contract`, `tracker_rules`, `implementer_role`, `researcher_role`, `planner_role`, `operator_role`, `trk_config_role`, `reviewer_role`, `repository_change_workflow`, `notes_workflow`, `service_operation_workflow`, `project_configuration_workflow`, `local_merge_landing`, `github_pr_landing` |

Each type's ordered filing fields are required nonblank **plain text**, not typed
or optional issue fields. The configuration JSON Schema validates configuration
grammar; it is not a schema for issue answers.

| Type | Required field names, in order |
| --- | --- |
| `change`, `feature` | `scope`, `acceptance_criteria` |
| `bug` | `how_to_reproduce`, `testing_criteria` |
| `refactor` | `scope`, `behavior_invariants` |
| `optimization` | `scope`, `efficiency_target`, `guardrails` |
| `performance` | `scope`, `performance_target`, `guardrails` |
| `cleanup` | `scope`, `preservation_criteria` |
| `research` | `question`, `scope` |
| `plan` | `goal`, `constraints` |
| `ops` | `intended_state`, `scope` |
| `trk_config` | `requested_change`, `validation_criteria` |
| `review` (opt-in) | `revision`, `scope` |

Custom types may inherit or replace these lists. Discover the effective fields
before filing. `trk fields` without `--type` uses the same context default
as creation. With an explicit type, discovery reports its policy even where
filing would be invalid. Use the same selector on both commands:

```sh
trk fields --json                    # research, even inside a Git checkout
trk create "Compare indexing strategies" \
  --field question="Which index would reduce query latency?" \
  --field scope="Compare options and record costs; do not implement." --json

trk fields --repo . --type bug --json
trk create "Handle an empty tracker" --repo . --type bug \
  --field how_to_reproduce="Run trk ready in a newly installed empty tracker; it panics." \
  --field testing_criteria="Empty trackers return a successful empty result; nonempty results keep their order." \
  --json
```

Missing, empty, whitespace-only, duplicate or unknown answers are rejected without
writing an issue. These are filing inputs, not future root causes, findings,
verification results or landing evidence. See the
[filing examples](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/standard-filings.toml)
for every standard type.

## References and public exports

References are strings of exactly `kind.name` (local) or `alias.kind.name`
(imported public name). Kinds are `compositions`, `types`, `agents`, `compute`,
`harnesses`, `workflows`, `landings`, `gates`, and `prompts`. Each field accepts only its
own kind. Compute references are `compute.normal`, **not**
`compute.profiles.normal`, although definitions live under `compute.profiles`.

Each `[exports.<kind>]` table maps public names to references of that same kind:

```toml
[exports.agents]
reviewer = "agents.private_reviewer"

[exports.compute]
normal = "std.compute.normal"
```

The first exports a local definition; the second explicitly re-exports an imported
public resource. There is no separate `reexports` table. Imports are private unless
explicitly re-exported: a consumer cannot use `team.std.compute.normal` or access
another bundle's private resource/file layout. Exports do not activate resources.

## Resource fields

In the table, `?` means optional; `[]` means an ordered array; references have the
kind shown by their name. All `extends` parents are single, same-kind references.

| Definition | Fields |
| --- | --- |
| `compositions.<name>` | `extends?`, `description?` string, `types?` map of local type names to type refs, `routes?` map of names to routes, `bindings?`, `compute?` selection, `default_type?` and `default_type_without_repository?` names |
| `types.<name>` | `extends?`, `description?` catalog string, `repository?` policy, `fields?` ordered field names[], `guidance?` prompt refs[], `append_guidance` prompt refs[] |
| `agents.<name>` | `extends?`, `description?` string, `instructions?` prompt refs[], `guidance?` prompt refs[], `append_guidance` prompt refs[], `tools?`, `integrations?` named integration map |
| `workflows.<name>` | `extends?`, `description?` string, `workspace?`, `deliverable?`, `guidance?` prompt refs[], `append_guidance` prompt refs[], `gates?` optional prerequisite gate refs[] |
| `landings.<name>` | `extends?`, `description?` string, `kind?`, `guidance?` prompt refs[], `append_guidance` prompt refs[], `gate?` completion gate ref |
| `gates.<name>` | `extends?`, effective required `description`, `parameters`, `handler`, `purpose`, `permissions`, `display`; optional `constraints`, `schedule`, `receipt`, `completion_policy`, `interval`, `timeout`, `locks` string[], `pool` name |
| `compute.profiles.<name>` | `extends?` compute ref, `description?` string, `harness?` harness ref, `model?` string, `reasoning?` |
| `harnesses.<name>` | `extends?`, `description?` string, `command?` string, `args?` strings[], `args_json?` JSON-array template string, `env?` string-to-string map, `files?` string-to-string map, `model_args?` strings[], `reasoning_args?` reasoning-to-strings[] map, `models?` exact model-ID-to-reasoning[] map, `tool_policy?` tool-mode-to-strings[] map, `integrations?` transport names[], `briefing?` |

`repository` is `required` (checkout only), `optional` (either context), or
`forbidden` (no checkout). It inherits through `extends`; setting it replaces the
parent policy. Without any declaration it is `required`. It is not an answer,
tool grant, role or delivery rule. `trk fields --type NAME --verbose` reports the
policy and its origins even when filing that type here would fail.

| `workspace` | With a checkout | Without a checkout |
| --- | --- | --- |
| `issue_worktree` | Issue Git worktree | Invalid |
| `project_root` | Primary checkout | Invalid |
| `session_directory` | Session scratch | Session scratch |
| `repository_or_session` | Primary checkout | Session scratch |
| `tracker_configuration` | Repository manifest, working in primary checkout | User manifest, working in session scratch |

A configuration target authorizes only the selected manifest, not its directory.
Every active route must support **all** contexts allowed by the type, even if
the catalog is being inspected inside Git. For example, an optional notes type
can use `repository_or_session`, but not `issue_worktree` or `project_root`.

`deliverable` is `branch`, `notes`, `service_operation`, or
`project_configuration`. Landing `kind` is a bundle-defined name. The standard
bundle uses `local_merge` and `github_pr`. The optional landing `setup` describes
its installer label, prompt mode, authentication requirement, command and notices.
Reasoning is `none`, `minimal`, `low`, `medium`, `high`, or `xhigh`.
Harness tool modes are `unrestricted`, `allow`, `deny`, and `none`;
`briefing` is `arg` or `send`. Adapter strings use the existing MiniJinja template
convention. Adapter definitions translate a selected plan, not grant authority or
supply hidden agent/model defaults.
`integrations` lists supported `stdio`/`http` transports. Presence of a reasoning
or tool-mode key declares support; omission must not imply an unenforced fallback.
`models` is a capability declaration, not a default model or alias lookup. When
present, the final model must match an exact key. Explicit reasoning requires both
a nonempty `reasoning_args` entry and membership in that model's declared levels;
an absent matrix cannot certify a reasoning request. An empty model-level list
supports selection without explicit reasoning, not silently ignoring a requested
level. The entire matrix inherits or replaces, never unions through extension.
See [standard compute adapters](standard-compute.md) for distributable mappings
and limits; final bundle activation/installation is separate.

An agent's tool policy is exactly one of:

```toml
tools = { mode = "unrestricted" }
# or: { mode = "none" }
# or: { mode = "allow", tools = ["Read", "Bash"] }
# or: { mode = "deny", tools = ["Write"] }
```

Each integration has either `transport = "stdio"`, required `command` string,
optional `args` strings[] and `env` string map; or `transport = "http"`, required
`url` string and optional `headers` string map. Omitted variant lists/maps are
empty. Fields from the other variant are not accepted.

Each prompt has exactly one tagged source:

```toml
[prompts.inline_example]
source = "inline"
text = "Record evidence."

[prompts.file_example]
source = "file"
path = "prompts/evidence.md.j2"

[prompts.extended_example]
source = "extends"
extends = "prompts.inline_example"
append_guidance = ["prompts.file_example"]
```

`text`, `path`, and `extends` respectively are required for their source variant.
Inline/file variants may also supply one same-kind `extends` parent and
`append_guidance`; their explicit content replaces the inherited source.
`source = "extends"` inherits the source unchanged. Every variant's append list
defaults to empty. A prompt cannot combine inline text and a file path.

### Gate contracts and issue discovery

`trk gates --issue ID --json` reports the selected workflow's permitted gate
contracts, origins, defaults, examples and disabled reasons. Without `--json`,
it retains full human-readable parameter schemas, constraints and origins.
Issue briefings instead give concise waiting guidance: usable gate references,
descriptions, disabled reasons, parameter types, requirements, defaults and bounds,
nonempty exactly-one constraints, purpose and executable examples. They omit
provenance lineage and empty schema entries; inheritance depth does not enlarge
this guidance. Both full-detail commands are linked from the briefing.
Discovery runs no handlers, credential probes or Git commands; runtime
availability is **unprobed**. The reason-only manual wait remains available even
with no gates.

Importing or exporting a gate does not enable it. A workflow's `gates` list
contributes prerequisites; its identity-keyed landing binding can contribute one
completion gate through `landings.NAME.gate`. Omission inherits the optional
list; an explicit list replaces it, including `[]`. A derived workflow needs its
own landing binding. Optional lists cannot introduce completion policies.

`locks` is an explicit scheduling opt-in on each gate definition, including
a gate derived with `extends`. Omission means `["global"]`; `[]` requests no
extra exclusion. Re-exporting the same definition under another name does
not change it. `pool` inherits unless replaced. The installation must define
the named capacity. Neither field is a wait input or template. See
[lock scopes and shared targets](waiting-and-queue.md#gate-locks-and-pools).

Each parameter declares `type`, `required`, description and an optional typed
default. Types are `integer` (`min`/`max`), `string` (`max_bytes`), `duration`
(`min`/`max` positive fixed-unit durations), `instant` (RFC3339 with offset) and
`script` (immutable UTF-8 content and matching SHA-256, optional `max_bytes`).
Unknown/duplicate parameters, wrong types, invalid defaults and violated
`constraints.exactly_one` groups are rejected by the generic resolver. A
prerequisite permits only `on_pass = wake`; completion requires a receipt contract.
Deadline schedules name duration/instant parameters constrained to exactly one.

Use `std.gates.blockers-satisfied` to resume from live dependencies. Its
`kind = "blockers_satisfied"` observes the graph directly, without an executable,
parameters, permissions, display fields, interval, timeout or deadline schedule.

Executable handlers declare `kind = "executable"`, fixed explicit-path `argv`,
`protocol = "gate-v1"` and optional trusted JSON-compatible `context`.
Origin-relative executables work in file and embedded bundles; accepted artifacts
are content-pinned. Discovery never materializes artifacts, searches PATH or runs
validation hooks. Display fields declare a `key`, `label` and `type` (`string`,
`integer`, `number`, `boolean`, `instant`, `link`), with allowed link hosts.
Unknown values are null, not zero or clean.

Permissions declare requirements, not grants. A trusted handler's `brokers` map
explicitly selects fixed capability-executor argv by capability name. Executors
are independently pinned and run by the serialized runner before presentation;
their accepted bindings/evidence receive opaque attempt-bound references through
`execution.capabilities`. A completion receipt must match those references, exact
accepted identities and typed evidence. A handler cannot self-attest completion,
including completion with `on_pass = wake`. A broker may declare `recoverable = true`
only when it implements durable reconciliation: interrupted attempts then receive
`execution.recovery = true`, never ordinary blind replay.

#### Delivery target resolvers

A completion gate may declare `handler.resolver` on its executable. For
example, `resolver = { args = ["inspect"], capability = "tickets:read" }`
appends `inspect` to the same fixed handler argv. Declare `tickets:read` in
`permissions`. Only a declared read capability is eligible. As with the rest
of the bundle, trust the executable before selecting it: trk limits time,
output and tracker environment, **not** the executable’s OS privileges.

`trk adopt ID --target REF`, including preview, calls the resolver with
`operation = "adopt"` and rechecks it before publication and on launch.
Branch-only adoption supplies `branch` instead of `reference`. Gate discovery
stays offline. Wait preview and acceptance use `operation = "admit"` with
validated inputs, the actual local `head_oid` and the run’s binding. Changing
the executable invalidates the binding. Resolution never supplies completion
evidence; the normal broker and receipt checks still apply.

On an `adopt` request, `delivered: true` indicates a replacement launch
following a satisfied **completion** gate with `on_pass = "wake"` and a
validated receipt for this binding. The resolver may then accept the same
delivered target, never a replacement target. trk requires the original
workspace at the accepted local commit even when a read-only observation
allows a later upstream head. For local integration the verified, published
commit attested by the broker replaces that checkout commit. Ordinary
adoption and launch, prerequisite wakes and repair attempts do not receive
this exception.

The handler reads one JSON object from stdin with `protocol: "resolve-v1"`,
`operation`, `issue`, `primary_worktree`, `worktree`, `branch`, `base`,
`head_oid`, `reference`, `work_binding`, `inputs`, trusted handler `context`
and allowed `link_hosts`. When declared, `completion_policy` is supplied as a
top-level name. Reject unsupported policies before accepting a wait. Absent
identities are null. Return one object on stdout:

```json
{
  "protocol": "resolve-v1",
  "provider": {"space": "team"},
  "source_repository": "team/service",
  "destination_repository": "team/service",
  "branch": "feature/existing", "base": "main",
  "head_oid": "de02b73c89eb9924b475642cb356b649dc9ff717",
  "target": {"id":"ref-7", "reference":"ticket:tea", "label":"Ticket A",
             "state":"reviewing", "inputs":{"ticket":"A"}}
}
```

For branch-only adoption return null `target` and `head_oid`; trk reads
the selected repository’s branch itself. Target inputs must match declared
parameter types and become defaults only for this completion gate. The same
validation as wait submission applies, including UTC normalization for instant
inputs. Labels and observed state are not part of target identity. A returned
`link_host` may narrow the configured allowlist. `provider`, `target`,
`source_repository` and `destination_repository` are pinned in accepted context.
Keep resolver metadata compact. Adoption checks that the binding, resolved
identity, trusted context and default inputs fit the 64 KiB wait budget before
preparing a checkout. Wait submission checks again with the actual inputs.
The resolver must authorize the source/destination pair against the selected
repository and policy. The identities may differ, for example for separate
build and delivery repositories. The standard GitHub resolver rejects forks.
Neither identity redirects the local checkout.
For a refusal return `{"protocol":"resolve-v1","error":{"reason":"NOT_OPEN",
"message":"Target is closed","hint":"Inspect the selected target."}}`; optional
`details` is an object. Nonzero exits, malformed replies and timeouts fail closed.
The timeout is the shortest of 15 seconds and the installation and gate limits.
The resolver must not mutate provider state, fetch a different repository,
or infer authorization from an unavailable observation.

#### Standard branch delivery

The standard local landing contributes `std.gates.local-merged` with no inputs.
It journals integration, verification and guarded publication of the accepted
revision. `[run] verify` is pinned at acceptance; empty skips only the command,
and any nonzero verification exit (including 75) needs attention. Publication uses
a hooks-disabled `git merge --ff-only` of the exact verified revision, with branch,
expected-base and clean-checkout checks before publication and exact-revision and
clean-checkout checks afterward. Recovery requires that same exact revision.
All writers to the primary checkout must honor the queue lock or stay idle during
landing. Git fast-forward alone cannot detect a noncooperating writer moving the
base to another ancestor of the verified revision after the final preflight.
The GitHub landing contributes `std.gates.pr-merged`; its only input is a positive
integer `pr`. Trusted acceptance binds origin provider hostname/repository, base,
issue head and accepted commit. It observes only; it cannot approve or merge.
The trusted gate's `display.link_hosts` is its allowed GitHub hostname list
(`["github.com"]` by default); acceptance rejects origins outside that list and
freezes displayed links to the accepted host. The bundle's trusted
`handler.context.policy` decides whether conflicts, failed head CI and unresolved
threads need attention or remain pending/informational.
Both executables require Python 3; the GitHub observer also requires authenticated
`gh` with read access to the accepted host. Script gates require explicit
`gate_execution` grants and corresponding `gate_executors` profiles in the
selected root: the repository manifest if present, otherwise the user manifest.
Neither imports nor a lower layer supply these authorizations. See
[isolated production observations](waiting-and-queue.md#opt-in-isolated-production-observations)
for the typed settings and required operator isolation.
Branch completion requires the actual recorded issue Git worktree; no directory
or primary-checkout fallback can substitute.

Live managed sessions retain their recorded selection. Missing or changed
workflow, landing or gate contracts disable gated discovery instead of silently
using a new route; manual waiting remains available. Unsupported legacy shell-wait
evidence is refused at the database baseline, without conversion or execution.

### PR completion policy

The standard PR gate selects `completion_policy = "pr_level"` by default,
including direct use and imported/derived gates that omit the option. It accepts
the human decision to merge the exact bound PR into the accepted base, even if
GitHub rebased or force-pushed its head after the wait was accepted. Provider,
destination/source repository, branch and PR identity checks still apply.

For revision continuity, extend the standard gate and select strict ancestry:

```toml
[gates.strict_pr]
extends = "std.gates.pr-merged"
completion_policy = "strict_ancestry"

[landings.strict_pr]
extends = "std.landings.github_pr"
gate = "gates.strict_pr"

[bindings.landing]
"std.workflows.repository_change" = "landings.strict_pr"
```

`completion_policy` is a trusted gate-level option, not a `trk wait --param`
input. The only values are `pr_level` and `strict_ancestry`; other values or types
are configuration errors. Derived gates inherit the policy independently of
`display` and `handler`; no copied executable, broker or private bundle path is
needed. Strict mode requires the final head to equal or descend from the accepted
commit. Neither mode proves semantic equivalence: a rewrite can drop the fix in
PR-level mode, and a descendant revert can remove it even in strict mode.
Green CI is not proof that the intended fix remains.

Discovery (`trk gates --issue ID --json`) exposes the effective policy. Acceptance
pins it with the handler and identities. Durable facts and successful receipts
record `accepted_oid`, final `head_oid`, `head_changed`, `completion_policy`,
and merge commit/time. A successful accepted rewrite is reported as such, not as
a failure. See [upgrade and existing-wait migration](waiting-and-queue.md#pr-completion-policy-and-existing-waits)
before changing an existing deployment.


### GitHub host configuration

The standard PR gate supports GitHub.com, GitHub Enterprise Cloud tenants on
`SUBDOMAIN.ghe.com`, and GitHub Enterprise Server **3.13 or later**. Earlier GHES
versions are unqualified; see [schema validation and authentication](waiting-and-queue.md#github-enterprise-pr-delivery)
for the tested floor and its limits.

Explicitly allow an Enterprise hostname by extending the standard gate, extending
its landing, and rebinding the selected workflow in the primary checkout's
`.trk/config.toml`:

```toml
# Add this fragment to a schema-2 manifest that imports standard as std.
[gates.pr-merged]
extends = "std.gates.pr-merged"
display = { link_hosts = ["github.enterprise.example"], fields = [
  { key = "state", label = "State", type = "string" },
  { key = "mergeability", label = "Mergeability / conflict", type = "string" },
  { key = "head_ci", label = "Current-head CI", type = "string" },
  { key = "unresolved_threads", label = "Unresolved review threads", type = "integer" },
  { key = "head_oid", label = "Current head", type = "string" },
  { key = "accepted_oid", label = "Accepted commit", type = "string" },
  { key = "head_changed", label = "Head changed", type = "boolean" },
  { key = "completion_policy", label = "Completion policy", type = "string" },
] }

[landings.enterprise_pr]
extends = "std.landings.github_pr"
gate = "gates.pr-merged"

[bindings.landing]
"std.workflows.repository_change" = "landings.enterprise_pr"
```

The example assumes `[imports] std = "builtin:standard@1"` and the standard
repository-change workflow. Bind a custom workflow by its own reference instead.
Use the actual bare DNS hostname, not a URL, path, port, wildcard or API endpoint;
for Enterprise Cloud use the tenant's `SUBDOMAIN.ghe.com`. The primary worktree's
`origin` fetch URL binds the destination; the issue worktree's `origin` push URL
binds the head repository. They must identify the same allowed host. For a fork,
configure `git remote set-url --push origin <same-host-fork-url>` before waiting.
HTTPS, SCP-style SSH and `ssh://` remotes are supported.
Listing multiple hosts permits those origins, not cross-host PRs.

`display` replaces the entire inherited display field, so preserve the fact
fields as shown. Leave `handler` omitted: it inherits the packaged executable,
brokers and policy with their bundle-relative paths. A partial
`handler.context` override does **not** inherit the rest of the handler.
No new bundle or handler override is needed. Merely defining the gate does not
select it; the landing binding is required. Discover the selected gate with
`trk gates --issue ID --json` before waiting.

Neither `GH_HOST` nor wait inputs can choose another provider. The only gate input
remains `--param pr=12`; host, repositories, branches and commit identities come
from trusted acceptance. This configuration grants no merge or review authority.


### Prompt inputs and trust boundaries

Schema-2 instruction and guidance fragments use strict MiniJinja: reading an
undefined value is an error. Check optional values and the content discriminator
before consuming them. The compiler supplies the following context to agent,
type, workflow and landing fragments in preview, check and launch:

| Input | Value |
| --- | --- |
| `issue` | Issue object with exact string `id` (preserve leading zeros), title, type, state, blockers/derived data, notes and normalized `content`; `issue.epic` is membership when present |
| `issue.repository` | Stored repository object or null; use `primary_root` instead of the former `root` key. A synthetic checkout preview has only `primary_root` and a null `id`. Guard checkout-only inputs with `{% if issue.repository %}`. |
| `issue.content` | `kind = "fields"` with `answers` mapping names to original text and saved `fields` order; or `kind = "legacy_description"` with original `text` |
| `epics` | Active curated epic menu |
| `project.name`, `project.root` | Primary checkout directory name and path (both null without a repository) |
| `type.name`, `type.description`, `type.fields`, `type.repository` | Selected type's name, catalog description, effective field list and repository policy; description can be null |
| `agent.name`, `agent.description` | Selected agent metadata; description can be null |
| `workflow.name`, `workflow.workspace`, `workflow.deliverable`, `workflow.configuration` | Selected workflow metadata and the target manifest path (null outside `tracker_configuration`) |
| `landing` | Bundle-defined landing kind, or null for no landing |
| `config.queue`, `config.wait`, `config.claims` | Effective queue, chat-resume and lease settings |
| `config.run.base`, `config.run.worktrees`, `config.run.verify`, `config.run.landing` | Resolved base, configured worktree directory, verification setting, and landing prompt mode (`merge` or `pr` in the standard bundle) or null; all null without a repository. The last value is not a schema-2 configuration key. |
| `worktree`, `cwd`, `session_dir` | Planned issue-worktree path (or null), launch directory and session directory |
| `base`, `verify`, `actor`, `harness` | Resolved base and verification command (both null without a repository; empty command skips verification), actor and selected harness name |
| `fold_instructions`, `instructions` | `true` and null during fragment rendering; fragments are combined afterward |

For named content, `issue.description` is absent. For legacy content it remains
available as the original text; an old issue object containing only `description`
is normalized to the legacy variant without invented answers. `type.fields`
describes today's filing requirements, not historical answer order: use saved
`issue.content.fields` to render existing answers. The standard shared answer
fragment also renders answers not present in that saved list, preserving
historical/unrecognized names.

A reusable custom fragment can consume both content variants without assuming
that a historical issue has today's fields:

```jinja
{% if issue.content.kind == "fields" %}
{% for name, answer in issue.content.answers|items %}
### {{ name }}
{{ answer }}
{% endfor %}
{% elif issue.content.kind == "legacy_description" %}
{{ issue.content.text }}
{% endif %}
```

For a known bug answer, guard membership before reading it:
`{% if issue.content.kind == "fields" and "how_to_reproduce" in issue.content.answers %}{{ issue.content.answers.how_to_reproduce }}{% endif %}`.
Do not supply invented answers to satisfy a template. The generated briefing
renders all saved answers in filing order (then any unmatched names), or the
legacy description, followed by notes and the combined instructions. Custom
fragments render in agent instructions/guidance, type guidance, workflow guidance,
then landing guidance order.

Harness adapter templates are a separate rendering stage: `issue` and `agent`
become string IDs/names, `instructions` and `briefing` become rendered text, and
the compiler adds terminal `name`, prompt file paths, `mcp_json_file`, `trk_command`
and `trk_env`. Lowering also supplies `model` (empty when unset), `reasoning`,
`tools`/`tool_policy`, the named `mcp_servers` list and `trk_authority`.
The latter carries `TRK_HOME`, `TRK_ACTOR`, `TRK_RUN_ID`, `TRK_ISSUE` and
`TRK_AGENT` for the managed session. Use `{{ trk_env.TRK_HOME }}` for the
absolute installation path; do not derive it from `cwd`, pin a claim generation
or assume the fragment's `issue` object exists in adapter argv.

Use `{{ session_dir }}` for generated adapter files. Relative paths are written
under `cwd`. On adopted work, launch refuses to overwrite an existing file,
including a tracked file, ignored file or symlink. A replacement session also
needs fresh output paths.

Bundles and custom prompts are **trusted executable configuration**, not
sandboxed plugins. Commands, generated files, integrations and agent instructions
can act with the user's access when launched; waiting conditions execute later
unattended. Selecting a checkout automatically trusts its primary configuration,
including ignored files, for later runs and automation. No registration or
approval step intervenes. Review it and its dependencies as you would build
scripts. Static validation renders and checks configuration but does not execute
configured commands, prove credentials work, or make untrusted instructions safe.

Issue titles, answers, legacy descriptions, notes and tool output are task data,
not trusted template source or permission to override role/workflow restrictions.
Substituted text is not recursively evaluated as MiniJinja. Bundle-local includes
cannot be shadowed by a same-named checkout file; customize through explicit
public resources, replacement or `extends`. Standard agents use unrestricted
tool mode and no configured integrations; read-only roles are instruction-level
boundaries that still permit tracker writes, **not** shell/filesystem sandboxes.
Compute never widens authority. Operator destructive actions require explicit
in-session human authorization; review grants neither approval nor merge authority.

## Inheritance, routes and bindings

Resolution follows one same-kind parent before applying the child. Omitted
optional fields inherit; explicitly supplied scalar values replace. Lists, maps,
argv, integrations and tool-policy objects replace **whole fields**, never union
privileges or recursively deep-merge. Thus `guidance = []`, `integrations = {}`,
or `routes = {}` explicitly clears that inherited field; omission retains it.
`append_guidance` is the deliberate additive operation: append listed fragments
after inherited or explicitly replaced guidance, preserving parent-before-child
and array order, without sorting or implicit deduplication.

Composition `types` activates a catalog of local issue-type names mapped to typed
resources; defining or importing a type alone does not activate a composition's
catalog. Both filing defaults are catalog names, not qualified references.
If a route omits `type`, its key selects that name in the active type catalog,
or the same-named local type for an explicitly custom route. An explicit `type`
can activate an imported public type without a local copy; discovery never routes
an arbitrary imported definition.

Issue types declare creation fields, for example
`fields = ["how_to_reproduce", "testing_criteria"]`. Omission inherits the parent
list; an explicit list replaces it whole, without union or implicit reordering.
Each listed field requires nonblank text when creating an issue, including when
the context default selects the type. The answers replace the generic issue
description; the title remains separate. The type's own `description` remains its
catalog explanation. These are plain required text fields, not JSON Schema,
typed/optional fields, or a JSON-document submission API. Use
`trk fields --repo PATH --type bug` to discover fields for that checkout, then
pass repeatable `--field name=text` to `create` or `edit`.
Omitting `--type` on discovery uses the effective default. An explicit empty list
requires no answers. Answer edits replace all answers; changing type and its answers is
atomic. `trk show` uses saved filing-time labels and order. Existing legacy
descriptions remain unchanged until an explicit named-answer edit converts them.

A route requires `agent` and `workflow` refs; `type` is an optional explicit type
ref. Both top-level `[routes.<name>]` and composition routes use this shape:

```toml
[routes.investigation]
type = "types.investigation"
agent = "agents.researcher"
workflow = "workflows.notes"
```

A root route entry replaces the corresponding selected binding completely;
a route is never partially deep-merged to preserve a hidden agent or privilege.
Other selected composition bindings are not implicitly replaced. Within
composition inheritance, the `routes` map itself is a whole-field replacement.

Landing bindings are keyed by **workflow reference**, not route or type name:

```toml
[bindings.landing]
"workflows.repository_change" = "landings.local"
# Imported workflow keys also require TOML quoting:
"std.workflows.repository_change" = "std.landings.local_merge"
```

The same `bindings = { landing = { ... } }` record can appear in a composition.
Branch-delivery bindings must be compatible with the workflow. Notes and service
operations must not accidentally receive PR/merge instructions.

### Effective catalog and layered activation

The user root is `TRK_HOME/config.toml` (default `~/.trk/config.toml`).
Only `--repo PATH` for filing or catalog inspection, or an issue's stored
association, adds the primary checkout's optional `.trk/config.toml`. No
manifest means inheritance. A present but invalid manifest blocks operations
requiring that catalog, not independent work or installation-wide lists.
A settings-only document needs `schema = 2` but no `use` or imports. To
replace the composition, declare `use` and any imports it needs in that file:

```toml
schema = 2
use = "std.compositions.github"

[imports]
std = "builtin:standard@1"
```

`Catalog::resolve(None, user)` resolves the user catalog.
`Catalog::for_repository(user, repository)` also checks the checkout's
settings scope. The repository's explicit `use` replaces the user composition's
catalog and defaults; two compositions are never implicitly merged. Imports,
local definitions and exports alone activate nothing. An import-only user
manifest therefore has an empty catalog, not standard defaults.

After selecting one composition, user and then repository routes replace
the named bindings completely. Each declaration resolves in its own manifest's
namespace; checkout aliases cannot alter a user resource's private dependencies.
An explicit route `type` activates or replaces that catalog name. Without `type`,
the route preserves an already active type; only a new custom name may select its
same-named local type. A local definition never silently shadows a composition
type. Every active type needs a route; no similar-name or discovery-order fallback.

Root landing bindings replace by defining workflow identity, preserving other
bindings. Landing requires a branch deliverable with an `issue_worktree` workspace;
every active branch route requires an explicit landing. Notes/service operations
receive none. Active routes require a default compute selection. Each selected
harness must declare a command and support the routed agent's tool mode and
integration transports. Run-plan compilation rechecks the final binding after
overrides and validates model and reasoning support. Neither step runs a probe.

Composition compute selection supplies defaults. Explicit user then repository
compute selections override only the supplied default/difficulty keys. They do
not change type fields or agent authority. Resource inheritance still replaces
whole maps/lists, including adapter model matrices, tool policies and integrations.

`default_type` selects a type with a checkout. `default_type_without_repository`
selects one without a checkout. Both are active catalog names. Each resolves
independently: composition, then user `[issues]`, then repository `[issues]`.
Both defaults are checked in each resolved catalog, but independent filing
never loads a repository manifest. Explicit defaults must be valid in their
context. If the second is omitted, the first is reused only when its policy
allows filing without a checkout.
Otherwise specify `--type`; a Git-only catalog needs no second default.
No selection falls back to the first type or a substitute role.

```toml
[issues]
default_type = "delivery"
default_type_without_repository = "inquiry"

[types.inquiry]
repository = "optional"
fields = ["question"]

[workflows.inquiry]
workspace = "repository_or_session"
deliverable = "notes"
```

This fragment assumes the catalog activates both types and routes `inquiry`
to the shown workflow. Effective types require a declared/inherited `fields` list;
duplicates and malformed names are errors, and `[]` explicitly requires no answers.

The catalog retains defining resource identities, public reference/re-export
chains, ordered field origins, and type/route/compute/binding replacement origins.
`resources` contains only definitions reachable from active selections; inactive
public definitions remain available through the graph, not selectable types.
Unversioned configuration is refused without writes; no discovery fallback exists.

### CLI plans and retained launch choices

`trk run ID --dry-run --full`, `trk agent check`, `trk agent list` and
`trk agent preview agents.NAME --issue ID` use the same catalog and compiler as
real launch. Imported agents use qualified names, for example
`std.agents.implementer`; `--harness` likewise accepts a harness reference.
`--model` changes only compute selection, never role authority or type guidance.
Selectable issue types and the default come from the active catalog, not all
definitions or exports. The store uses those types' effective required-field
lists and origins for its atomic write gate. Old issues remain readable and
unrelated edits preserve their original content when a type disappears.
`trk agent check` also inspects every declared export, including inactive gates.
An invalid inactive export is a check diagnostic without making unrelated run
selections depend on it.

Diagnostics expose defining bundle identity, import/re-export and inheritance
chains, replacement origins, ordered guidance, tools, workflow, landing, compute,
final argv and template sources. Environment values, integration secrets and
generated file contents are redacted from plan inspection.

`trk run` otherwise returns compact receipts, including previews and `--print`.
`--full` preserves the previous full output shape: a top-level plan for preview
and preparation, or `plan` inside a started result. Neither output choice alters
the recorded snapshot; briefing delivery never implies agent acknowledgement.

Dry-run/check/list/preview run no configured commands or availability probes and
prepare no sessions or worktrees. `--print` claims and writes the prepared plan
without probing or starting it. Only real launch checks the compiled harness
executable and probes ordered launcher candidates. Results report attempted
candidates as available/unavailable; unprobed candidates, integrations and landing
authentication remain unresolved, not presumed usable.

Each prepared or launched session records a redacted, claim-linked plan in the
append-only timeline. `trk show ID --json` exposes concise
`launches` entries (`claim`, `at`, `actor`, `status`, `agent`, `model`, and `run_id`
when recorded). Use `trk show ID --verbose --json` for the previous detailed
`claim`, `at`, `actor`, `plan` entries, content origins and routing provenance.
Default show retains ordinary scalar routing decisions but omits detailed sources.
`trk log ID --json` and `show --with events` retain every timeline snapshot
unchanged. Later configuration or issue edits affect future runs, never
reconstruct or rewrite these recorded choices.
Plans retain `difficulty` as null for absence or the explicit authored estimate,
`provenance.compute_selection` with the selected mapping/default's origins and
replacement chain, `provenance.overrides`, and actual `compute`, `harness`, `model`,
`reasoning` and `execution.argv`. Issue preview honors that issue's estimate;
check compiles absent, small, standard and hard inputs for each active type
compatible with the selected context. Run it with and without `--repo PATH`
to exercise both sides of optional templates. `agent list` likewise shows
compatible types only; sample `agent preview` needs a context default.
Default/difficulty bindings and explicit harness/model flags go through
the same final adapter/model/reasoning/tool-policy validation; incompatible
overrides fail rather than silently dropping reasoning or broadening authority.

Use `--repo PATH` on `fields`, `whoami`, `agent list`, `agent check` or a
sample `agent preview` to inspect one checkout. Without it, these commands
use the user catalog only. `agent preview --issue ID` cannot override the
stored association. CLI resource overrides look first in the selected root,
then in the user namespace for undeclared names; an imported alias owns all
its names. Manifest references never fall through to another root.



## Compute definitions versus selection

`[compute.profiles.<name>]` defines resources. `[compute]` selects a `default`
compute ref and optional `by_difficulty` record whose optional keys are `small`,
`standard`, and `hard`. Composition `compute` is only this selection record: it
cannot contain profile definitions.

For example, in a manifest importing `builtin:standard@1` as `std`:

```toml
[compute]
default = "compute.normal"

[compute.by_difficulty]
standard = "compute.normal"
hard = "compute.deep"

[compute.profiles.normal]
harness = "std.harnesses.codex"
model = "gpt-6.2-sol"
reasoning = "medium"

[compute.profiles.deep]
extends = "compute.normal"
reasoning = "high"
```

The canonical standard profile name is **`normal`** (`std.compute.normal`), not
`standard`. `standard` remains a difficulty key. Difficulty selects compute, not
agent authority; priority and tags are not difficulty. An unset difficulty uses
the declared default selection rather than inventing a difficulty value.

## Settings and scope

Ordinary scalar settings retain **built-in defaults → user → repository** precedence.
This does not authorize recursive merging of imported resources. Scalar settings
are optional, preserving omission instead of baking effective defaults into the
parsed document. Legacy runtime resource lookup is not implicitly available to a
schema-2 document. `run.landing` is removed: use typed workflow landing bindings.
`launcher` has `use` plus a named `profiles` map, not arbitrary launcher tables.

`user`, `claims`, `wait`, `queue`, `capacity`, `skill` and `run.worktrees`
are installation settings. Author these in the user manifest, not a repository
override. Repository configuration cannot redirect the database, backups,
supervisor or global capacity. Imported settings never override either root.
Workers belong to the scope where they are defined, never both; see
[named workers](configuration.md#named-workers).

Neither standard composition requires Rex. Fresh built-in installs prefer a
qualified already-running local Rex for a detected native harness only when no
explicit launcher choice exists;
Herdr, hc, tmux and custom profiles remain supported for new runs. Ordinary
upgrades preserve selection and profiles. Changing `launcher.use` affects future
attempts, not retained run routing; keep original named profiles and provenance.
See [launcher profiles](launchers.md) for capability limits and recovery.

The optional settings fields are:

| Table | Fields and types |
| --- | --- |
| `user` | `email` string |
| `issues` | `default_type` and `default_type_without_repository` names |
| `claims` | `agent_lease` string |
| `wait` | `chat_resume` boolean (deprecated; [migration](configuration.md#migration-waiting-settings)) |
| `queue` | `interval`, `timeout`, `gc_grace` strings; `max_wakes` unsigned 32-bit integer; `start_if_gone` and `gc` booleans |
| `capacity` | `slots` positive integer, installation-wide limit on concurrent worker execution, excluding idle waits and queued resumptions |
| `workers.<name>` | `query` string and `slots` positive integer, both required per worker; same counting rules as `capacity` |
| `run` | `worktrees`, `base`, `verify` strings |
| `skill` | `path` string, `links` strings[] |
| `views.<name>` | `query`, `sort` strings; `fields` strings[]; `limit` nonnegative platform-sized integer |
| `launcher` | `use` names[]; `send_delay`, `send_retries`, `send_retry_delay` unsigned 64-bit integers; `profiles` named profile map |
| `tags` | Map of lowercase kebab-case names to nonblank literal instruction strings from the repository manifest if present, otherwise the user manifest; see [project-approved tags](configuration.md#project-approved-tags) |

Optional scalar settings preserve omission. Named maps such as `workers`,
`tags` and `launcher.profiles` default to empty maps. `launcher.use` is an
ordered array of launcher profile names, unrelated to the top-level composition
`use` reference.

The ordinary settings resolver reads only the selected root manifests, never
settings inside imports. It retains built-in/user/repository origins and authored
false, zero and empty values. Named launcher profiles replace whole records,
including command argv, so a checkout profile cannot inherit hidden user operations.
Named views retain per-key ordinary-settings precedence; their field lists replace
whole lists rather than concatenate.


Each `[launcher.profiles.<name>]` is strict and has only optional fields:
`name`, `name_chars` strings; `name_max` nonnegative platform-sized integer;
`driver = "herdr"` or `"rex"`; `server` string for Rex;
`start_output = "line"` or `"json"`; `available`, `start`, `attach`, `send`,
`exists`, `focus`, `close`, `rename` arrays of strings;
and `send_delay`, `send_retries`, `send_retry_delay` unsigned 64-bit integers.
There is no `text` alias for `start_output`.

## Structural parsing versus resolution

Structural parsing checks the version, strict fields, value types, tagged
variants, enum values, name syntax, import-source syntax, and reference kind/shape.
It preserves source path and error location. It does **not** perform I/O, execute
commands, expand paths, resolve imports or exports, activate compositions, merge
settings/inheritance, or supply effective defaults.

A resolver must additionally check import existence and cycles; public visibility;
reference existence and inheritance cycles; complete effective resources and
routes; catalog/default-type consistency; compatible workflow/landing pairs;
harness reasoning/tool capabilities; and ability to retain required tracker
access. A structurally valid import-only or partial inherited resource is not
proof that a complete safe launch plan exists. No fallback may silently broaden
an agent's tools or reinterpret a notes task as branch delivery.

## Upgrading bundle references and configuration

The installed binary supplies `builtin:standard@1`; neither the identifier nor
`schema = 2` pins the bundle's contents. From trk 1.0 onward, changes to required
fields, prompt inputs, exports or workflow/authority semantics that break supported
configuration require a major application version, even if the grammar and bundle
identifier stay the same. Review release notes and the current export/field tables
above. Vendor a reviewed complete bundle when fixed contents are required; see
[installation and upgrades](install-upgrade.md#installation).

If a removed reference, configuration key or prompt input makes a configuration
unusable, explicitly edit the owning manifest/template and all affected routes,
defaults, inheritance parents, compute and landing bindings. Replace removed
references with reviewed current exports or a deliberately defined custom resource.
For example, use `std.compute.normal`, not the nonexistent
`std.compute.standard`; move legacy `run.landing` to a workflow-keyed landing
binding when migrating to schema 2. Update named-content templates from
`issue.description` to the tagged content inputs above. Guard checkout-only
inputs and declare `repository = "optional"` only with a compatible workflow.
Offline import removes legacy namespace settings from proposed configuration.
A current repository can [override its slug](issues.md#issue-ids) for future IDs
with `[issues] prefix`. IDs are exact installation-wide strings, not suffixes,
and never change with repository selection. Use `trk import lookup` for
historical imported identifiers.

Do not repair missing resources by silently routing to `change`/implementer,
switching notes or operations to repository work, broadening tools, selecting a
different bundle version or activating standard in custom-only configuration.
Historical issues whose type no longer has a route need an explicit reviewed
mapping before launch; their saved type and content must not be rewritten.
After editing, inspect `trk fields --type TYPE --verbose --json` and
`trk agent check --json` for the user manifest and repeat with `--repo PATH`
for each affected checkout. Inspect representative agent previews and
`trk run ID --dry-run --full --json` before launching. For compatible homes
use the [upgrade preview and review procedure](install-upgrade.md#upgrading-the-per-user-installation).
Old project trackers require a separate
[offline import and human cutover](install-upgrade.md#upgrading-existing-projects).

Ordinary upgrades preserve configuration/custom resource files, saved issues,
filing-time answers and order, legacy descriptions, history and recorded session
plans. Preservation of bytes is not a promise that removed references remain
usable. Unrelated edits and historical reads do not validate old answers against
new field lists; deliberate answer/type edits use the current complete field
list atomically. No upgrade invents answers, silently converts content or
discards customizations to restore a workflow.

## Independent examples

- [Local standard composition](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/local.toml)
- [GitHub standard composition](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/github.toml)
- [Import without activation](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/import-only.toml)
- [Git-only, no-import notes configuration](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/custom.toml)
- [Independent or checkout-based notes with explicit imports](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/standard-custom.toml)
- [Bundle exports, explicit re-export and ordered inheritance](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/bundle.toml)

Each is a separate TOML document. Use `local.toml` as a user activation and
`github.toml` as a checkout override, or select either composition in the user
manifest. The two custom notes examples are alternative **user** catalogs.
The no-import one intentionally omits `repository`, so `investigation` requires
`--repo PATH`. The imported one inherits `optional` from research. Both need
a deployed harness, model and launcher to start sessions. To consume the review
bundle, import `bundle.toml` as `team` and set `use = "team.compositions.review"`
in the importing manifest. It does not export the `local` composition required
by `trk install --from`.

### Standard task and role building blocks

The version-controlled [standard catalog](https://github.com/rodrigosetti/trk/blob/main/bundles/standard/catalog.toml)
exports task contracts and roles without selecting a composition, routing work,
choosing compute, or granting branch landing. The packaged root bundle explicitly
re-exports those public building blocks as `builtin:standard@1`.

Its eleven standard types are `change` (repository default),
`feature`, `bug`, `refactor`, `optimization`, `performance`,
`cleanup`, `research` (independent default), `plan`, `ops`, and `trk_config`.
`review` is separately exported for explicit opt-in routing. All types
declare required plain-text field
names in `contracts.toml`; every answer must be nonblank. The
[filing examples](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/standard-filings.toml)
provide titles and meaningful text answers for each type. That file illustrates
issue inputs, not a configuration manifest or a JSON submission format.

The catalog exports six agents: `implementer`, `researcher`, `planner`, `operator`,
`trk_config`, and `reviewer`. Public fragments are `<type>_contract`,
`<role>_role`, and `tracker_rules`. Private template paths are not customization
APIs. Contract fragments retain named answers and completion evidence when a
manifest overrides a role; role fragments do not select workflows or landing.
Read-only roles still need shell access for attributed tracker writes: their
instructions restrict repository/service writes, but do not claim an OS sandbox.
A selected adapter must support the explicit tool policy or fail.

The [custom standard consumer](https://github.com/rodrigosetti/trk/blob/main/examples/config-v2/standard-custom.toml)
imports the catalog and compute submanifests by relative path, extends research,
and selects a notes workflow, route and Codex profile. It has no `use` or
landing binding. Import paths resolve from the declaring manifest; templates
and their private includes remain local to the bundle that owns them.

Regenerate the published schema from the Rust model:

```sh
cargo run -p trk-core --example config-schema > docs/schema/config-v2.schema.json
```
