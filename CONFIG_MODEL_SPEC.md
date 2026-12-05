# Composable configuration model — design record

This document records the design from **trk-500**, **trk-1cb**, **trk-ttj** and the
standard catalog work. Proposal language below preserves that design history;
it is not a claim that schema 2 remains unimplemented. For current grammar,
exact public exports, required filing fields, prompt inputs and examples, use
[the schema-2 reference](docs/config-schema-2.md). Section 6 records the current
release policy: the bundled API can break between releases without a new major.
Earlier compatibility promises are superseded, not release gates.

The configuration grammar retains its machine-readable schema. Type-owned issue
fields remain required plain text, never typed/optional fields or per-type JSON
Schemas. Saved issues, original answers and custom resources remain preserved
even when configuration needs explicit migration.

## 1. Separate meaning, authority, compute, and delivery

A composition binds independently named, typed resources:

| Resource | Owns | Does not own |
| --- | --- | --- |
| Issue type | What work means, required creation fields, expected evidence, task-specific guidance | Agent privileges, model choice, branch delivery |
| Agent | Role, instructions, tool access and configured integrations | Issue semantics, difficulty, workspace or landing selection |
| Compute profile | Harness, model and reasoning configuration | Tool authority or task guidance |
| Harness adapter | Translation of the resolved plan into harness-specific argv, files and tool-policy controls | Permission to weaken the selected agent's tools |
| Workflow | Workspace and deliverable: repository change, notes, service operation | Whether a repository branch lands locally or through a PR |
| Landing policy | Delivery of a repository branch | Instructions for non-branch deliverables |
| Composition | Type catalog, routes, compute defaults and delivery bindings | A second lifecycle/state machine |
| Prompt fragment | Reusable, ordered guidance or instruction content | Implicit routing or tool grants |

A route binds an issue type to an agent and a workflow. The composition supplies
the landing binding for branch-producing workflows and compute selection defaults.
An explicit route can replace a binding without cloning the type or agent.

An agent override changes the role/instructions/tool policy, **not** the issue type.
Bug evidence and guidance survive `--agent`. Selecting a more powerful model does
not grant more tools. A compatible model/harness can run the same role without a
parallel copy of its instructions.

### Type-owned creation fields

In **schema-2 mode**, each issue type declares or inherits a simple list of
field names, for example `fields = ["how_to_reproduce", "testing_criteria"]`.
Every listed field requires a **nonblank text answer** at creation. Resolve the
active type from explicit selection or the effective project default before
checking answers; using the default does not waive any required field. Inactive
exports are not selectable types.

The answers **replace the generic issue description**, not the title. A type's
catalog `description` still explains when to choose that type; it is metadata,
not an issue's content or a default answer. There are no per-type JSON Schemas,
typed fields, optional fields or JSON-document submission requirement. Text may
contain Markdown or multiple lines; it is not parsed as JSON or template source.
The unrelated machine-readable schema for TOML configuration remains in scope.

An omitted `fields` declaration inherits through the single same-kind `extends`
parent. An explicit list replaces the **whole list**, never unions with the
parent's fields. An effective type without a declared/inherited list is invalid.
Names must be unique and nonblank; reject malformed declarations with their
origin. An explicit `fields = []` clears inherited fields and requires no answers;
it does not restore a generic description. Guidance append and route/agent/compute
overrides do not alter the effective fields. Retain their origin and inheritance/
replacement chain.

Proposed creation transaction:

1. Resolve and validate the active type/default and its effective field list
   with the shared catalog resolver.
2. Require exactly one text answer for every listed name. Reject omitted,
   empty or whitespace-only answers, duplicate answers and unknown names.
   Test blankness without discarding the author's original text.
3. Report the selected type, field-list origin and missing/invalid field names,
   including how to inspect the required fields. Do not invent answers or fill
   them from the title, catalog description or generic description.
4. Only after successful validation write the issue, creation event, membership
   and blocker edges atomically. Failure leaves no issue or associated records.
   All creation surfaces, including editor/integration paths, use this gate.

Persist answers as named text values with their filing-time field list and origin,
not just a concatenated prose rendering. Later config changes must not rewrite or
retroactively invalidate existing answers. Answer edits validate against the
then-effective field list; changing type requires matching answers for the target
type, atomically. Unrelated edits and historical reads remain possible even if a
type has since disappeared. Explicit conversion of legacy descriptions follows
the same gate, without requiring conversion merely to read or work an old issue.

Fields describe **inputs known when filing work**, not completion evidence. A bug
can require reported reproduction instructions and testing criteria; it must not
require the future root cause, fix commit, passing regression output or proof of
landing. Those remain attributed notes, links and workflow deliverables produced
during work. Complete answers alone do not establish that the report is true or
that the task is complete.

### Workflows and landing

The standard repository-change workflow uses an issue branch/worktree in Git and
requires a landed change as its deliverable. The local and GitHub compositions
share the same types, agents, workflows and routing; their repository delivery
binding differs: **verified local merge** versus **GitHub PR**. Do not fork the
implementer role or bug type merely to change this binding.

A notes workflow delivers findings in the issue; a service-operation workflow
delivers an operation plus its verification record. They do not produce a branch,
so neither receives a merge nor PR recipe, even in the GitHub composition. A
project-configuration workflow may have its own explicit primary-checkout scope;
it must not accidentally inherit repository-change landing.

Reject a branch landing policy paired with a workspace/deliverable that cannot
produce that branch. Do not silently create a worktree, ignore the policy, inject
PR instructions into research, or reinterpret a service operation as a code edit.
Outside Git, a session directory is not a branch: branch delivery must fail with
an actionable diagnostic unless an explicitly selected compatible workflow applies.
Shared tracker attribution, claims, waiting and completion rules remain intact.

### Difficulty is not priority

Optionally persist a triager- or human-selected difficulty of `small`, `standard`,
or `hard`. Priority still expresses urgency/readiness ordering; a P0 can be small
and a P3 can be hard. The triager is an explicit actor choosing an input, not an
LLM dispatch step hidden inside launch.

At launch, map difficulty to project-configured compute profiles. An unset value
uses the composition/project's declared default compute selection without
inventing or persisting a difficulty. Record the difficulty input (including
absence), selected profile, harness, model, reasoning and any explicit overrides
with the launch provenance. Keep that selection stable for the session; later
issue/config edits affect later launches, not live retuning.

Explicit `--harness` and `--model` choices override compute choices only. Recheck
adapter capabilities and the agent's tool policy after overrides. An unsupported
tool policy or reasoning request is an error, not a reason to fall back to broader
access. Tool restrictions remain harness controls, not an operating-system sandbox;
tracker CLI access must still be possible for agents responsible for the lifecycle.
There is no LLM dispatcher, automatic difficulty inference, or live model escalation.

Tags are descriptive, not authority or dispatch inputs. Start with named, ordered
guidance fragments for cross-cutting concerns such as incident evidence. Do not
add tag expressions that select roles, grant tools, or secretly change compute.

## 2. Keep TOML; make composition an application feature

Retain TOML and deserialize into a strict typed Rust model, not an untyped tree
whose arbitrary maps happen to merge. Publish a machine-readable schema for editor
support and structural validation, aligned with that model. Reject unknown fields,
invalid enums and wrong field types. Semantic validation must also resolve typed
references and check capabilities; schema validation alone cannot do that.

Switching to YAML would not provide filesystem composition:

- [YAML 1.2.2 anchors and aliases](https://yaml.org/spec/1.2.2/#3222-anchors-and-aliases)
  refer to nodes within one document. They do not import another file; a YAML
  stream containing several documents does not create cross-document aliases.
- Neither the [YAML specification](https://yaml.org/spec/1.2.2/) nor the
  [TOML specification](https://toml.io/en/v1.0.0) defines a standard filesystem
  include facility. Application-specific `!include` is not portable YAML behavior.
- [Git config includes](https://git-scm.com/docs/git-config#_includes) resolve a
  relative path against the declaring config file and insert its contents at the
  include location. Borrow the declaring-file anchor, not textual insertion.
- [Docker Compose include](https://docs.docker.com/reference/compose-file/include/)
  loads an included application with its own path context. It is an application
  feature, not a YAML feature. trk likewise defines its own import semantics, but
  does not adopt Compose's environment interpolation or flatten resources together.

### Import contract

`[imports]` maps a local alias to either an absolute TOML manifest path, a TOML
manifest path relative to the **declaring manifest's directory**, or the reserved
built-in identifier `builtin:standard@1`.

Resolve every nested import from its own declaring manifest. Once the project or
user manifest is selected, importing has no dependence on the caller's cwd, the
launched issue worktree, or the launcher's cwd. Do not search for similarly named
bundles in ancestor directories or elsewhere. The built-in bundle has an embedded
resource context rather than a checkout-relative path.

No URL/network fetch, environment substitution, shell expansion (including `~`),
glob expansion, directory scanning, or executable import hooks. A file dependency
must be named explicitly. Relative template resources within a bundle also resolve
against that bundle, never against the consuming project or process cwd.

**Import exposes names; `use` activates a composition.** Merely importing an agent,
workflow, or composition neither routes work to it nor installs its privileges,
settings, or prompts into the effective plan.

### Names, exports and visibility

References are qualified by alias and kind, for example `std.types.bug`,
`team.agents.database_engineer`, and `team.compute.deep`. Local definitions live in
local kind namespaces such as `types.incident_fix`. Distinct import aliases do not
flatten into one global filename namespace; accidental name collisions must not
pick a winner based on traversal order.

A bundle's public API exports typed compositions, types, agents, compute profiles,
harness adapters, workflows, landing policies, and selected prompt fragments.
Export logical names, **not internal file paths** such as `prompts/_bug.md.j2`.
Consumers must not depend on the bundle's directory layout. Moving a private file
without changing its public resource behavior is not an API break.

Transitive imports are private unless the intermediate bundle explicitly
re-exports a typed name. If team internally imports vendor, the project cannot
reach `team.vendor.agents.writer` by guessing its graph. A public team resource may
still depend on that private vendor resource; resolution retains the internal
origin without exposing a new consumer name.

Template includes inside an imported resource are bundle-local. A project file
with the same basename cannot silently replace an internal standard template.
Customization uses public fragments, explicit resource replacement, or `extends`,
not filename shadowing into a bundle's private implementation.

## 3. Deterministic extension and precedence

A resource can have **one same-kind `extends` parent**. Resolve that parent first,
then apply explicit child replacements. No multiple inheritance, mixins with
implicit conflict resolution, or generic recursive deep merge.

Scalar fields replace explicitly. Lists, argv, tool-policy objects and integration
configuration replace as complete fields rather than unioning privileges or
concatenating commands. Omitted fields inherit only through the declared parent.
The deliberate additive operation is `append_guidance`: append named prompt
fragments in listed order after inherited guidance. Chains retain parent-before-
child order. Do not sort, implicitly deduplicate, or treat append order as a way to
override tool policy. Replacing guidance must be explicit, not an accidental
consequence of changing the agent.

Selecting a composition establishes its defaults and routes; project route entries
explicitly replace the named bindings they specify. Other bindings, including the
selected composition's compatible landing policy, remain. A newly defined type
needs an explicit route unless supplied by the active composition. No routing from
tags, definition discovery order, or similarity to an existing type name.

Ordinary scalar settings retain **built-in defaults < user < project** precedence
(for example identity, prefix, base branch, queue timing, verification command).
That existing settings rule is not permission to deep-merge imported typed
resources. Namespaced imports do not gain authority by appearing in a higher
settings layer. Authority-bearing fields and argv must have explicit replacement
provenance; a partial map must not broaden a tool policy through recursive merge.
Legacy mode retains its existing settings and resource lookup rules (section 7).

## 4. Illustrative configurations

These are separate TOML documents. Field spellings below are the proposal's
illustrative surface, not implemented commands or a published final schema.

### Minimal standard local composition

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"
```

New normal installs can select this composition instead of copying a standard
resource tree into each project. Project identity and ordinary scalar settings
remain local. The corresponding GitHub setup changes `use` to
`std.compositions.github`; it does not copy or rewrite role instructions.

### GitHub composition with incident-specific guidance and compute

```toml
schema = 2
use = "std.compositions.github"

[imports]
std = "builtin:standard@1"
team = "../../engineering/trk/bundle.toml"

[types.incident_fix]
extends = "std.types.bug"
append_guidance = ["team.prompts.incident_evidence"]

[routes.incident_fix]
agent = "team.agents.database_engineer"
workflow = "std.workflows.repository_change"

[compute.by_difficulty]
hard = "team.compute.deep"
```

Assume the team bundle explicitly exports the named agent, fragment and compute
profile. The relative team path is anchored at this config file, even when the
issue launches in `.trk/worktrees/<ID>`. The new type inherits bug semantics;
the route selects a specialist role, while retaining the composition's PR landing
binding for repository changes. Other difficulty mappings/default compute remain
those of the selected composition unless explicitly replaced.

**Hard bug on GitHub:** a human or triager marks an `incident_fix` issue `hard`.
Launch resolves inherited reproduction/root-cause/regression guidance, then appends
incident evidence guidance, selects the database engineer and `team.compute.deep`,
and uses the repository-change worktree with PR delivery. The profile's
harness/model/reasoning cannot widen the engineer's tools. Overriding the agent
still retains both bug and incident guidance. Neither the issue's priority nor an
`incident` tag participates in this selection.

### Proposed bug fields, discovery and creation

The following is a proposed schema-2 type definition, not a current seeded type.
The catalog description remains distinct from each issue's text answers:

```toml
[types.bug]
description = "Reported incorrect behavior requiring reproduction and regression coverage"
fields = ["how_to_reproduce", "testing_criteria"]
```

The implemented discovery interface is `trk fields --type bug --json`, or
`trk fields --json` for the effective default. It returns the ordered required
field names and their origin. Authors and integrations discover those names
before filing rather than reverse-engineering a prompt. `trk agent check`
validates declarations and representative rendering without inventing answers.
`--json` selects output formatting, not input format:

```sh
trk fields --type bug --json
trk create "Empty ready query crashes" --type bug \
  --field 'how_to_reproduce=Install an empty tracker in a disposable project, then run trk ready --json. It panics; expected: success with an empty result.' \
  --field 'testing_criteria=An empty tracker returns an empty result without a panic. A tracker with one ready issue still returns that issue.' \
  --json
```

The title stays a title. Each `--field name=text` supplies plain text, not a JSON
document. Schema-2 `-d/--description` is rejected with guidance to answer the
type's fields, not silently stored alongside them. If the effective
`[issues] default_type` is `bug`, the same command without `--type bug` requires
exactly these answers. An editor presents one required text input per name.

Proposed failure examples (each fails **before any issue is written**):

| Input | Diagnostic / outcome |
| --- | --- |
| No `--field` answers | Missing `how_to_reproduce` and `testing_criteria`; point to field discovery. Never substitute the title or catalog description. |
| Only `--field 'how_to_reproduce=Run trk ready on an empty tracker; it panics.'` | Missing `testing_criteria`. |
| `--field 'how_to_reproduce='` with testing criteria supplied | Empty required answer: `how_to_reproduce`. |
| `--field 'how_to_reproduce=   '` with testing criteria supplied | Whitespace-only required answer: `how_to_reproduce`. |
| Duplicate `how_to_reproduce` answers or an unknown field name | Reject ambiguity/unknown name, listing the accepted names; do not silently overwrite or discard text. |
| Any of these inputs without `--type` when the default is `bug` | Same no-write gate; report that default selection resolved to `bug`. |

### Proposed reading and prompt contract

Issue JSON exposes a discriminated content value: new schema-2 issues have
`content.kind = "fields"` and `content.answers` mapping the required names to
their original text, with the filing-time list/origin available for inspection.
Legacy issues have `content.kind = "legacy_description"` and `content.text`
preserving their description verbatim. No synthetic answers are introduced.
This is a machine-readable output/storage representation, not a requirement for
authors to submit JSON.

`show`, dashboard/editor readers and exported issue data expose that content
without requiring today's field list to accept historical answers. Human readers
render labeled text in the declared order, preserving multiline/Markdown content;
machine readers retain the names and original text rather than parsing a summary.
Historical or unrecognized fields must not be silently discarded.

Prompt templates receive the same tagged `issue.content`. For named answers,
`issue.content.fields` retains filing-time order and `issue.content.answers`
retains the original text, including historical names not in today's declaration.
After checking the variant and membership, a bug fragment can read
`issue.content.answers.how_to_reproduce` and
`issue.content.answers.testing_criteria`. Generic briefings render all saved
answers, including unmatched names; legacy content renders `issue.content.text`.
Named content has no parallel `issue.description`; legacy content retains that
description context. Answer text is data, never evaluated as MiniJinja source or
authority to override role restrictions. Preview/check/launch normalize these
inputs identically; check uses representative filing answers, not fabricated
future evidence. The [current prompt contract](docs/config-schema-2.md#prompt-inputs-and-trust-boundaries)
documents all supplied variables, a guarded example, strict undefined handling,
bundle-local includes and the separate harness-adapter context.

### Fully custom activation

Omit `use` to opt out of activating a standard composition. Imports can still
supply building blocks; importing standard does not activate its routes. Define
all required routes, compute defaults and compatible landing bindings explicitly:

```toml
schema = 2

[imports]
std = "builtin:standard@1"

[issues]
default_type = "investigation"

[types.investigation]
extends = "std.types.research"

[routes.investigation]
agent = "std.agents.researcher"
workflow = "std.workflows.notes"

[compute]
default = "std.compute.normal"
```

This example intentionally has no branch deliverable and no landing policy. A
fully custom repository-change route would also need an explicit branch landing
binding; it must not acquire one merely because standard was imported.

### Preserve this project's type vocabulary

The project currently defaults to `feature` and has custom `cleanup` and `review`
types. It also has persisted issues with other type names. A migration must map
and retain those definitions/routes rather than normalize stored names to `change`
or reinterpret every review as implementation. For example, a project can retain
its code-change vocabulary on top of the local composition:

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"

[issues]
default_type = "feature"

[types.feature]
extends = "std.types.change"
description = "New capability or user-visible enhancement"

[types.cleanup]
extends = "std.types.change"
description = "Behavior-preserving maintenance"

[routes.feature]
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"

[routes.cleanup]
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"
```

This is a feature/cleanup excerpt, not a complete migration of this repository.
Retain `review` with its existing reviewer role, tool policy, guidance and workspace
intent explicitly; do not infer it from a standard type or silently give it an
implementer's authority. Its deliverable and any landing binding need an explicit
mapping in migration preview. Retain all other persisted type definitions too;
changing the default affects new issues only. No automatic issue-type rewrite.

## 5. One resolver, inspectable plans

Use one resolver for dry-run, `trk agent check`, and real launch. Resolve in stages:

1. Parse strict manifests; identify the config grammar and legacy/v2 mode.
2. Load explicitly named imports; collect typed public names and origins. Diagnose
   cycles by manifest identity and preserve the import chain.
3. Resolve single-parent extension and ordered guidance, including whole-list
   field inheritance/replacement; activate the composition and explicit bindings.
4. Resolve issue type, role override, workflow/deliverable, landing, and compute.
5. Validate references, template inputs/includes, and required adapter capabilities;
   render instructions and produce the effective launch plan.
6. Only real launch executes the plan. Dry-run and check expose/validate it without
   running configured commands or creating a live agent session.

The shared plan prevents preview promising one tool policy while launch uses
another, or agent check missing type-specific guidance. `agent check` validates
exports/routes and representative rendering; dry-run applies the real issue's
inputs. Neither guarantees an external service is authenticated or a future
command will succeed. Validation must not run harnesses, availability probes,
MCP commands, shell substitutions, or bundle-supplied verification/landing code.
Real launch may perform its explicit operational checks after static validation.

Show **why**, not just the final strings: selected composition and bundle identity,
type and inheritance chain, route replacements, ordered rendered guidance,
agent/tool policy, workflow/workspace/deliverable, landing or its absence, compute
input/default/overrides, harness/model/reasoning, final argv and template sources.
Attach declaring manifest/path and source location to each choice, including
re-exports and shadowed/replaced values; identify embedded resources by bundle
version and installed binary identity. Retain launch selection provenance rather
than recomputing historical selections from today's configuration.

Diagnostics must include the referring field and origin, the import/extension
chain where relevant, expected kind/capability, and the failing target:

- Missing import/template path: report the spelling and resolved absolute path,
  anchored at the declaring file; never silently try cwd or a user fallback.
- Unknown or unexported name: identify the namespace and available public names.
- Wrong-kind reference: for example `agent = "std.types.bug"` expects an agent.
- Cycles: report the complete import or `extends` cycle, including aliases that
  resolve to the same manifest; do not recurse until stack exhaustion.
- Incompatible landing/workspace, unsupported reasoning, or unavailable tool-policy
  enforcement: reject before dispatch, including when an explicit flag caused it.

Bundles are **trusted local configuration**, not sandboxed plugins. They can
contain commands that execute at launch or landing and instructions that influence
an agent. Static validation does not make an untrusted bundle safe, but validation
itself must never execute those commands. Network credentials or environment used
by an eventual harness are distinct from forbidden import-time expansion/fetching.

## 6. Grammar version and bundled API release policy

`schema = 2` versions the **configuration grammar and resolver semantics**. It is
not the SQLite/JSON schema number and does not identify a bundle release. Keep
the machine-readable configuration grammar schema; required issue answers remain
plain text, not typed/optional fields or a separate per-type JSON Schema.

`builtin:standard@1` identifies the **public distribution API packaged with the
installed binary**. Resolving it downloads nothing. It follows binary upgrades;
`@1` is neither a byte-for-byte content pin nor a backward-compatibility promise.
Releases may change or remove exports, required filing fields, prompt inputs,
completion/landing meaning and authority/tool expectations **without a new `@`
major**. No shims or `standard@1` backward-parity gate are required. Validate the
current package's intentional behavior, not parity with a previous binary.
Unsupported API identifiers and removed references must be diagnosed, never
redirected to another API, role or workflow.

The [current public export and field inventory](docs/config-schema-2.md#current-public-exports-and-required-filing-fields)
is derived from `bundles/standard/bundle.toml` and `contracts.toml`. It lists all
twelve exported types (eleven active plus opt-in review), six agents, twelve
compute profiles, five harnesses, four workflows, two landings, two compositions
and twenty-five prompt fragments. The supported prompt inputs/examples and
trust boundaries are documented in that reference, not inferred from private
paths or old prompt wording.

When removed refs/config make a project unusable, explicitly migrate the owning
manifests/templates and all affected routes, defaults, parents, compute and
landing bindings. Review changed meaning and authority; do not silently substitute
implementer/change, turn notes or operations into branch work, broaden tools or
activate standard in custom-only configuration. Preserve historical issue type
strings and content, defining an explicit compatible route before launching a
type whose route has disappeared. Ordinary upgrades preserve saved issues,
original answers/order, legacy text, history, session plans and custom files;
preserved bytes do not guarantee obsolete configuration remains usable.

Vendor a complete reviewed bundle as local TOML/resources, recording provenance
and content identity, when exact reproducibility is needed. Import that manifest
by path and review updates explicitly, including dependencies that still reference
builtins. A path alone is not an immutable content pin. See the
[upgrade/migration procedure](docs/install-upgrade.md#upgrading-existing-projects).

## 7. Legacy installs and explicit migration

An unversioned installed configuration stays in legacy mode. Do not add `schema`,
a standard `use`, new template scoping, or bundle import behavior during an ordinary
upgrade. Preserve settings precedence, whole-file project-over-user agent/type
shadowing, and legacy project-first template include semantics. Preserve custom
files; removed or invalid configuration requires explicit migration, not fallback.

Explicit migration needs a non-mutating preview of the old and proposed effective
plans, not just a textual diff of config files. Compare all routed and persisted
types: meaning and guidance, rendered instructions/prompt inputs, tools and MCP
configuration, harness/model/reasoning and argv, workspace/worktree behavior,
deliverable, landing policy and provenance. Surface any unresolved mapping, missing
definition, policy weakening or changed behavior before applying anything.

Apply only an explicitly accepted migration. Type strings persisted on issues are
not renamed or dropped. Existing unresolved legacy type names must be diagnosed
and mapped deliberately, not hidden by rewriting history. Do not rewrite active
sessions or retune their plans as part of configuration migration.

Legacy-mode creation remains unchanged. After an explicit schema-2 migration, new
issues require all named text answers, but existing descriptions remain verbatim
legacy content, visible in readers and prompt context without validation against
new field lists. Preview must show those lists/default, changed creation inputs
and template consumption, and any explicit content conversion separately.
Migration must not invent reproduction instructions, criteria or other answers;
conversion occurs only when an author supplies valid answers and accepts it.
Preserve the original description in history on conversion.

Seed-copy cleanup is part of that explicit migration only. Remove a seeded copy
only when **known unchanged provenance** identifies its original seed and confirms
it is unchanged. Filename resemblance, resemblance to the current seed, or today's
installer defaults are not sufficient proof. Preserve modified or unknown-origin
files, report them, and require explicit resolution of collisions. Retaining a
file must not silently preserve behavior in the preview but drop it on apply.

Preserve `--minimal`: it remains a shared-config installation without project-local
agent/type/prompt copies, and must not force a standard composition over the user's
shared configuration. Existing minimal projects remain in legacy mode until they
explicitly migrate; v2 shared configurations may explicitly import/activate bundles.
Do not delete existing project resources on minimal install or ordinary upgrade.

## 8. Delivery sequence and non-goals

1. **Resolver and distribution foundation first:** strict model/schema, typed
   imports/exports and extension, type-owned required text fields and atomic
   validated creation/storage/readers, standard local/GitHub compositions, shared
   preview/check/launch plan and content context, origin diagnostics and retained
   provenance; then explicit legacy migration preview/application with safe
   seed-copy handling. This stage works without a difficulty field.
2. **Persisted difficulty and compute routing second:** optional attributed
   difficulty input, project `by_difficulty` mappings, recorded selection and flag
   overrides, with the same capability checks and no live retuning.

These are implementation milestones, not code in this change. No runtime changes
are requested here. No new lifecycle, LLM dispatcher, remote bundle registry,
automatic download/update mechanism, arbitrary include scripting, generic deep
merge, tag-based authority, or hard security sandbox is part of this proposal.

### Existing implementation ownership

Extend the **existing** config-bundles plan from **trk-qhp**, not a parallel fields
project. Proposed acceptance belongs to these tracked slices:

| Existing issue | Required-field responsibility |
| --- | --- |
| `trk-f3n` — strict grammar/schema | Type `fields` list representation and structural diagnostics; keep type catalog descriptions and unrelated config grammar schema. No per-type JSON Schema. |
| `trk-e3n` — effective catalog | Required effective lists, single-parent inheritance/whole replacement, default selection and field provenance. |
| `trk-761` — CLI integration/history | Field discovery and all create/edit/editor gates; atomic named-text persistence; human/JSON/dashboard readers and legacy discriminator. No JSON-document input requirement. |
| `trk-m3r` — run-plan compiler | Tagged answers/legacy prompt context, safe complete rendering, parity across preview/check/launch without fabricated creation evidence. |
| `trk-2wn` — standard contracts/templates | Define/inherit field lists for all eleven types and opt-in review; every field requires nonblank text; distinguish filing inputs from work evidence; meaningful examples and answer-aware templates. |
| `trk-gw7` / `trk-yp5` — migration | Preview creation/field/template changes; preserve legacy descriptions/history, explicit author-supplied conversion only. |
| `trk-hwb` — current-package release gate | Packaged explicit/default creation success and missing/empty/blank/duplicate/unknown no-write failures, inherited/replaced lists, reader/template/legacy cases; no previous-release bundle API parity requirement. |

The existing catalog → compiler → CLI chain provides prerequisites; the existing
bundle, migration and release dependencies still apply. Do not block grammar
delivery on later CLI storage work or add a duplicate field resolver/store.

## 9. Acceptance scenarios for implementation

These scenarios describe future behavior; documenting them does not claim that
the current CLI implements schema 2.

| Scenario | Required observable outcome |
| --- | --- |
| Type fields | Each effective type defines/inherits a list of unique nonblank names; invalid/missing lists fail with origin. Explicit `[]` clears the list. No per-type JSON Schema or typed/optional fields. |
| Field inheritance | Child omission inherits; explicit replacement replaces the whole list; agent/route/compute overrides do not change it. |
| Explicit/default creation | Title plus all required nonblank text answers succeeds for explicit bug or default bug; discovery exposes the same names and provenance. No JSON-document submission needed. |
| No-write input failures | Missing, empty and whitespace-only answers, duplicate answers and unknown names fail with field diagnostics; no issue/event/edges/membership are persisted. |
| Later edits and history | Answer/type edits validate atomically; unrelated edits/history survive field-list removal or change without losing answers. |
| Readers and prompts | Named text reaches show/export/dashboard/editor and templates intact; legacy descriptions remain available without invented answers; check/preview/launch agree. |
| Creation versus evidence | Bug filing needs reproduction instructions and testing criteria, not a root cause or passing test results; completion still requires the separate evidence contract. |
| Field evolution | Required fields may change within `@1`; new filing/answer edits use the current list while historical content retains its saved answers and filing-time list. |
| Minimal local config | Standard routes activate from `use`; repository changes receive verified merge delivery without project seed copies. |
| Switch local to GitHub | Same roles/types/workflows; only branch delivery changes to PR. Notes/service operations contain no PR or merge recipe. |
| Hard incident bug on GitHub | Reproduction, root-cause and regression guidance precede incident evidence; specialist tools stay intact; hard selects team deep compute; worktree change delivers by PR. |
| Override bug agent | Both inherited bug and appended incident guidance remain; tools come from the explicitly selected role, not from difficulty. |
| Priority, difficulty and tags | P0/small and P3/hard select compute by difficulty, not priority; adding/removing descriptive tags changes no routing or authority. |
| Difficulty absent; later edited | Declared default compute is recorded with absent difficulty; an edit affects the next launch, never the live selection. |
| Explicit harness/model | Supported override appears with origin in argv/provenance; an adapter lacking required tool enforcement or reasoning fails without fallback. |
| Import without use | Names are referenceable but no imported composition activates; a fully custom notes route needs no landing; a custom branch route without delivery fails. |
| Cwd/worktree independence | Resolve the same manifest from project root, nested cwd and linked worktree: identical imports, template sources and effective plan. |
| Nested relative and absolute imports | Each relative path anchors at its own manifest; absolute paths remain absolute. Missing path reports both spelling and resolved target with origin. |
| Forbidden import mechanisms | URL, env/shell expansion, glob and directory discovery requests fail validation without fetching, expansion, scanning or command execution. |
| Namespace and re-export | Same local export name in two aliases remains distinct; private transitive names are inaccessible; explicit typed re-export works. |
| Bundle-local includes | A project template sharing a private standard basename cannot alter the imported resource; explicit public customization is visible in provenance. |
| Bad references and cycles | Unknown/unexported/wrong-kind refs, import cycles and extends cycles fail with referring source and chain; duplicate aliases to one file cannot evade cycle detection. |
| Extension order and replacement | One same-kind parent works; multiple/wrong-kind parents fail; ordered guidance appends stay ordered; argv/tool replacement never unions privileges. |
| Incompatible workspace | Branch landing with notes, service operation or a branchless workspace is rejected, not ignored or silently converted. |
| Ordinary settings layers | Project queue/base/identity scalar overrides user, which overrides built-in; typed resource authority is not recursively merged. |
| Resolver parity | Check and issue dry-run use the same resolver as real launch, including guidance and policy errors; validation runs none of the configured commands. |
| Installed bundle upgrade | The current package follows the installed binary with no downloads; breaking bundle changes need no new major. Removed refs/config require explicit migration, never workflow fallback; vendored content remains under user control. |
| Unversioned upgrade | Existing whole-file shadows and project-first includes still resolve as before; no automatic schema/use insertion or seed removal. |
| Explicit migration preview | Per-type instructions, guidance, tools, argv, worktree and landing differences have origins; feature(default)/cleanup/review and all persisted type names survive accepted mapping. |
| Seed provenance and minimal | Only explicitly migrated, proven unchanged seed copies are removable; modified/unknown files remain; `--minimal` keeps shared resources without forced activation. |

## 10. Open questions for review

These details need agreement before freezing the public schema; they are not
alternatives to the decisions above.

- **Exact export/re-export and binding syntax:** finalize serialized table/field
  names for public exports, composition routes and workflow landing bindings. Keep
  typed namespaces, import-versus-activation and private transitive imports fixed.
- **Standard catalog and defaults:** ratify remaining catalog/field details,
  required prompt inputs, and portable default compute behavior across installed
  harnesses. Section 11 proposes the catalog and canonical compute names; every
  effective type requires a field list under section 1. Which reasoning modes can
  each adapter faithfully express and validate?
- **Difficulty interface:** choose create/edit/triage flags, attributed persistence
  and launch-history representation, plus how a project declares its default.
  The values, optionality, independence from priority and launch-only mapping are
  already decided; no hidden classifier or live tuning.
- **Migration/provenance artifact:** choose the review/apply interface, retained
  snapshot/hash format and source-location representation. How are users shown
  unresolved persisted types and legacy include-scope differences before approval?
- **Path identity and vendoring:** specify symlink identity/relative-anchor rules
  and portable vendoring layout, while retaining declaring-manifest resolution,
  deterministic cycle detection and no import-time execution or fetching.
- **Current-package conformance:** validate the shipped exports, required fields,
  prompt inputs, authority and workflow behavior. Section 6 supersedes any former
  `standard@1` backward-compatibility gate; no older-release parity is required.
- **Field interface details:** finalize discovery/create/edit spellings,
  filing-time list/origin storage and presentation widgets. The proposed `fields`
  list and tagged `issue.content` illustrate the contract: every field requires
  nonblank text, answers replace the description for new schema-2 issues, lists
  inherit or replace as a whole, and legacy text is preserved without fabrication.
  Per-type JSON Schemas, typed/optional fields and required JSON-document input
  are not alternatives.

## 11. Proposed standard bundle catalog and task contracts

**Proposal only — not current behavior.** This standalone appendix expands the
catalog proposal from **trk-br9** with the engineering contracts in **trk-50a**.
It specifies proposed exports and activation for `builtin:standard@1`, not a
runtime, installer, seed, database, or CLI change. Earlier sections and illustrative
configurations remain intact; this appendix supplies the proposed catalog names
for the catalog question in section 10, not a finalized configuration schema.

Here `std` is the import alias for the standard bundle. The canonical compute
profiles are `std.compute.light`, `std.compute.normal`, and `std.compute.deep`.
`standard` is the difficulty input, **not an extra profile or alias export**.
The [current exact exports and required field lists](docs/config-schema-2.md#current-public-exports-and-required-filing-fields)
supersede historical catalog sketches. Earlier local types named `feature` and
`cleanup` intentionally retain their explicit definitions and routes; sharing a
basename with a standard export does not replace them or migrate stored issues.
That local `cleanup` example need not acquire the narrower standard contract.

### Active catalog and default routes

Both `std.compositions.local` and `std.compositions.github` activate the same
**eleven first-class issue types**, default routes, roles, and workflows below.
`change` is the generic default for new issues; a more specific type expresses
the task's acceptance contract, not its urgency, compute tier, or authority.
Type names below denote `std.types.<name>`; role and workflow names denote
`std.agents.<role>` and `std.workflows.<workflow>`.

| Type | Default role / workflow | Deliverable / required evidence |
| --- | --- | --- |
| `change` | `implementer` / `repository_change` | Generic repository change, verified against the issue's acceptance criteria and landed through the selected composition. |
| `feature` | `implementer` / `repository_change` | New or extended capability, with explicit acceptance criteria and evidence that the requested behavior works. |
| `bug` | `implementer` / `repository_change` | Reproduction of the failure, recorded root cause, fix, and regression coverage showing the failure is prevented. |
| `refactor` | `implementer` / `repository_change` | Supported code restructured under named behavior invariants, with verification at affected boundaries. |
| `optimization` | `implementer` / `repository_change` | Improved resource efficiency or cost at equivalent output, with comparable baseline/result measurements, guardrails, and tradeoffs. |
| `performance` | `implementer` / `repository_change` | Runtime service-level target met, with a comparable reproducible workload and baseline/result measurements against the target. |
| `cleanup` | `implementer` / `repository_change` | Shown-obsolete or unused artifacts removed after checking consumers, with evidence that supported behavior remains intact; no redesign. |
| `research` | `researcher` / `notes` | Answer to a scoped question, supporting evidence, and explicit uncertainty or remaining unknowns. |
| `plan` | `planner` / `notes` | Recorded, linked set of new or reused well-scoped trk issues with acceptance criteria and real dependency blockers; no launches. |
| `ops` | `operator` / `service_operation` | Intended operational state reached and verified, with initial state, actions, results, and required authorization recorded. |
| `trk_config` | `trk_config` / `project_configuration` | Scoped current-project tracker configuration change and validation record; not changes to the standard bundle source. |

These are distinct task contracts, not tags. In particular, `refactor`,
`optimization`, `performance`, and `cleanup` are active in **both** compositions,
all sharing `implementer` / `repository_change`. No separate engineering agents
or implicit compute assignments accompany them. Role overrides retain the type's
evidence obligations; compute choices never supply a different tool policy.

Each catalog type, including opt-in `review`, must define or inherit a field list
under section 1. The table lists **completion deliverables/evidence**, not fields
all required at filing. For example, research takes a question/scope, plan takes
the goal/constraints, review takes a revision/boundary, ops takes intended state/
scope, and engineering types take criteria/invariants/targets as appropriate.
Answers to research questions, decomposition links, findings, operational results,
root causes and baseline/result evidence are produced during work, not fabricated
to pass create. Both compositions share the same fields as well as the catalog.

### Engineering boundaries and acceptance

- **Refactor:** restructure code that remains supported, naming the behavior that
  must not change: public API results, error semantics, persisted formats, or
  ordering, for example. Verify those invariants at the affected consumer/API,
  storage, or integration boundaries, not just the new internal structure.
  Example: split a supported parser into stages while preserving accepted input,
  diagnostics, and output ordering.
- **Cleanup:** remove artifacts demonstrated to be obsolete or unused. Check
  consumers, references, build paths, and relevant external/public contracts
  before removal; an internal search alone cannot prove a public API unused.
  Verify remaining supported consumers. Example: delete a retired adapter and
  its unused fixtures after confirming no supported route or consumer uses them.
  Redesigning a live adapter is refactor, not cleanup.
- **Performance:** address a runtime service-level metric, such as p95 latency,
  throughput, a regression, or a runtime budget. State the metric and target,
  workload/input scale, environment, and measurement method so baseline and
  result are reproducible and comparable; preserve correctness and other named
  guardrails. Example: restore p95 query latency below 100 ms on the same
  documented workload, rather than merely claiming the code is faster.
- **Optimization:** improve resource efficiency or cost for equivalent output
  within explicit correctness and service-level guardrails. Record the resource
  or cost metric, comparable workload/method, baseline and result, plus tradeoffs.
  Examples: fewer allocations per parse, fewer bytes transferred per sync, or
  fewer paid API calls for the same answers without breaching a latency budget.
  A resource saving alone does not prove a latency target, nor does lower latency
  alone establish a resource or cost saving.

Choose the type by the **primary acceptance metric**, not every secondary benefit.
If caching must meet a latency budget, use `performance`; if it must reduce paid
API calls at equivalent output within that budget, use `optimization`. A refactor
may remove dead helpers, and a performance fix may reduce allocations: neither
requires duplicate issues for the same work. Use separate issues only for genuinely
separable deliverables, with real dependencies where needed.

### Non-branch contracts

**Research** records the answer and its evidence in the issue, distinguishing
observed facts from inference and uncertainty. A recommendation to change code
is not itself a landed repository change.

**Plan** creates or reuses well-scoped trk issues with explicit acceptance criteria.
Inspect existing issues before creating work; rerunning or revising a plan reuses
matching issues and updates the recorded plan rather than creating duplicates.
Set difficulty only when justified, never as mandatory planning bookkeeping.
Add blockers only for real prerequisites, not a preferred execution order.
Record the proposed decomposition, rationale, and linked issue IDs on the plan
issue. Planning must not launch sessions or start the child work. It is done when
the actionable plan is recorded, **not** when all child issues finish; children
have their own lifecycle and completion evidence.

**Ops** delivers a verified operational state, not a repository branch. Record the
initial state and intended result, state-changing actions, and post-action
verification. Obtain explicit user authorization **before destructive or
irreversible action**, even when the action is routine, urgent, or assigned light
compute. A compute profile does not grant permission or waive this requirement.
Repository fixes discovered during operations belong in linked repository-change
issues rather than silently expanding the operation's scope.

**Tracker configuration** is limited to the current project's tracker
configuration and its validation. It does not cover tracker runtime source,
standard bundle definitions or seeds, user-wide settings, or other projects.
Changing the distributed standard bundle is repository work, not `trk_config`.
An explicitly scoped project-configuration workflow may handle already-tracked
project configuration directly; that does not create a branch landing or PR
obligation.

### Opt-in independent review

`std.types.review` is an additional **opt-in export**, not a twelfth active type
in either standard composition. A project can explicitly activate a route to
`std.agents.reviewer` / `std.workflows.notes`. Its deliverable is independent
findings scoped to an identified revision and review boundary: record the revision,
scope, evidence, actionable findings, and limitations (or that no findings were
found within that scope). It does not implement fixes or inherit implementer
authority. Findings about one revision do not certify a later revision.

Review is not automatically launched, a mandatory PR gate, or implied merge
approval. Activating it does not add an approval requirement to local landing or
authorize a GitHub merge; any such project policy must be explicit. Existing local
`review` definitions retain their deliberately mapped role, authority, and intent.

### Same catalog, different branch landing

The compositions differ **only in branch landing**, not in active catalog, default
routes, role/tool authority, task evidence, or compute selection:

- **Local:** `repository_change` uses an issue branch/worktree and lands by verified,
  serialized local merge. Integrate the current base and verify the combined result
  in the issue worktree before fast-forwarding the primary checkout under the
  serialized queue. Empty configured verification skips that command, not the
  merge. No automatic review or approval gate is added.
- **GitHub:** the same repository-change work produces a PR and tracks its outcome;
  opening a PR is not completion of landing. The issue waits for the required
  merged result, surfacing failed checks or conflicts for repair. PR creation or
  tracking implies **no merge approval or authority to merge**.

`plan`, `research`, `ops`, and `trk_config` receive **no PR or branch landing**
recipe in either composition. Their completion is the plan, answer, operation, or
scoped configuration deliverable respectively. Opt-in review likewise delivers
revision-scoped findings, not a branch. A workflow without a branch cannot inherit
repository landing merely because the GitHub composition was selected.

### Difficulty, compute, priority, and authority stay independent

Difficulty is an optional attributed issue estimate, not a type, role, priority,
or permission level. These are the proposed defaults in both compositions;
projects may explicitly override compatible compute bindings as in section 4.

| Difficulty input | Proposed compute selection | Intended sizing |
| --- | --- | --- |
| `hard` | `std.compute.deep` | Complex reasoning or investigation. |
| `standard` | `std.compute.normal` | Ordinary work of moderate scope. |
| `small` | `std.compute.light` | Bounded, routine work across any eligible type; not an ops-specific tier. |
| Unset | `std.compute.normal` | Default selection; leave the issue estimate unset, without persisting `standard`. |

The estimate selects harness/model/reasoning through the compute profile at
launch. Priority orders urgency/readiness; it does not choose compute. Type
selects task meaning/evidence, role selects authority, workflow selects workspace
and deliverable, and composition selects branch landing. No inference from tags
or automatic difficulty classification changes these axes. Explicit compute
overrides still require adapter compatibility and enforcement of the selected
agent's tool policy; `light` is neither a permission downgrade nor a bypass, and
`deep` is not a permission upgrade.

Short proposed scenarios:

- A P0 `bug` estimated `small` uses light compute while retaining reproduction,
  root-cause, regression, and repository landing obligations.
- A P3 `refactor` estimated `hard` uses deep compute with named behavior invariants
  and the same implementer authority, not a privileged refactoring agent.
- A routine `ops` issue estimated `small` can use light compute, but destructive
  data removal still requires prior authorization and operational verification.
- A `performance` issue with no estimate uses normal compute without storing an
  estimate; switching local to GitHub changes its landing to PR tracking, not its
  workload, target, evidence, or tools.
- A GitHub `plan` estimated `hard` produces linked issues and real blockers without
  launching children or opening a PR; a rerun reuses that issue set. Its completion
  does not wait for those children.

These are acceptance examples for the proposal, not claims about installed routes,
available CLI estimate flags, current seeds, or implemented compute selection.
