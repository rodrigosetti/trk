# Composable configuration model — design proposal

**Status: proposal for collaborative review, not a reference for implemented features.**
This document captures the user-endorsed direction from **trk-500**. The deliverable
for **trk-1cb** is this document only: no runtime, installer, database, seeded
configuration, or CLI behavior changes. Examples illustrate the proposed grammar;
they are not configuration to paste into the current binary.

Sections 1–8 describe agreed design decisions and their consequences. Section 9
contains proposed acceptance scenarios for implementation. Section 10 isolates open
questions; those questions do not reopen the agreed separation of responsibilities.
For current behavior, see [the configuration reference](docs/configuration.md).

## 1. Separate meaning, authority, compute, and delivery

A composition binds independently named, typed resources:

| Resource | Owns | Does not own |
| --- | --- | --- |
| Issue type | What work means, expected evidence, task-specific guidance | Agent privileges, model choice, branch delivery |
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
default = "std.compute.standard"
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
3. Resolve single-parent extension and ordered guidance; activate the selected
   composition and apply explicit local bindings/replacements.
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

## 6. Two independent version contracts

`schema = 2` versions the **configuration grammar and resolver semantics**. It is
not the SQLite/JSON schema number and does not identify a bundle release.

`builtin:standard@1` versions the **public distribution API**. The bundle is
packaged with the installed trk binary; resolving it downloads nothing. It follows
binary upgrades within its compatible API line, so `@1` is not a byte-for-byte
content pin or a promise to retrieve an old binary's bundle.

The stable contract covers public export names and kinds, their meaning, prompt
inputs, workflow/deliverable semantics, and authority/tool-policy expectations.
Compatible fixes and additive exports are allowed. Internal paths and exact prompt
wording need not freeze, but a wording change that changes obligations or authority
is not merely cosmetic. Removing/renaming exports, changing required prompt inputs,
changing completion/landing meaning or broadening role authority requires an
explicit new API line such as `builtin:standard@2`; never redirect `@1` to `@2`.
A binary unable to provide a requested supported API must diagnose that request,
not silently pick a different one.

Vendor a bundle as local TOML/resources, with recorded provenance and content
identity, when exact reproducibility is needed. Import that vendored manifest by
path and review updates explicitly. Filesystem imports are not remotely managed
packages, and an import path alone is not an immutable content pin.

## 7. Legacy installs and explicit migration

An unversioned installed configuration stays in legacy mode. Do not add `schema`,
a standard `use`, new template scoping, or bundle import behavior during an ordinary
upgrade. Preserve settings precedence, whole-file project-over-user agent/type
shadowing, and legacy project-first template include semantics. A binary upgrade
must not quietly make old custom files stop participating in resolution.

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
   imports/exports and extension, standard local/GitHub compositions, shared
   preview/check/launch plan, origin diagnostics and retained provenance; then
   explicit legacy migration preview/application with safe seed-copy handling.
   This stage must work with declared compute defaults without a difficulty field.
2. **Persisted difficulty and compute routing second:** optional attributed
   difficulty input, project `by_difficulty` mappings, recorded selection and flag
   overrides, with the same capability checks and no live retuning.

These are implementation milestones, not code in this change. No runtime changes
are requested here. No new lifecycle, LLM dispatcher, remote bundle registry,
automatic download/update mechanism, arbitrary include scripting, generic deep
merge, tag-based authority, or hard security sandbox is part of this proposal.

## 9. Acceptance scenarios for implementation

These scenarios describe future behavior; documenting them does not claim that
the current CLI implements schema 2.

| Scenario | Required observable outcome |
| --- | --- |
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
| Installed bundle upgrade | Compatible `@1` fixes/additions follow the installed binary with no downloads; breaking semantics require explicit `@2`; vendored content stays unchanged. |
| Unversioned upgrade | Existing whole-file shadows and project-first includes still resolve as before; no automatic schema/use insertion or seed removal. |
| Explicit migration preview | Per-type instructions, guidance, tools, argv, worktree and landing differences have origins; feature(default)/cleanup/review and all persisted type names survive accepted mapping. |
| Seed provenance and minimal | Only explicitly migrated, proven unchanged seed copies are removable; modified/unknown files remain; `--minimal` keeps shared resources without forced activation. |

## 10. Open questions for review

These details need agreement before freezing the public schema; they are not
alternatives to the decisions above.

- **Exact export/re-export and binding syntax:** finalize serialized table/field
  names for public exports, composition routes and workflow landing bindings. Keep
  typed namespaces, import-versus-activation and private transitive imports fixed.
- **Standard catalog and defaults:** ratify the initial public names (including
  illustrative `std.compute.standard` and notes workflow names), required prompt
  inputs, and portable default compute behavior across installed harnesses. Which
  reasoning modes can each adapter faithfully express and validate?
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
- **Compatibility gate:** define conformance fixtures for the `standard@1` prompt,
  authority and workflow contract so a purported compatible fix cannot silently
  broaden privileges or change completion obligations.

## 11. Proposed standard bundle catalog and task contracts

**Proposal only — not current behavior.** This standalone appendix expands the
catalog proposal from **trk-br9** with the engineering contracts in **trk-50a**.
It specifies proposed exports and activation for `builtin:standard@1`, not a
runtime, installer, seed, database, or CLI change. Earlier sections and illustrative
configurations remain intact; this appendix supplies the proposed catalog names
for the catalog question in section 10, not a finalized configuration schema.

Here `std` is the import alias for the standard bundle. The canonical proposed
compute profiles are `std.compute.light`, `std.compute.normal`, and
`std.compute.deep`. Earlier illustrative `std.compute.standard` references mean
`std.compute.normal` in this catalog: `standard` is the difficulty input, **not
an extra profile or alias export**. Earlier local types named `feature` and
`cleanup` intentionally retain their local definitions and routes; sharing a
basename with a proposed standard export does not replace them or migrate stored
issues. In particular, that local `cleanup` example need not acquire the narrower
standard cleanup contract below.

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
