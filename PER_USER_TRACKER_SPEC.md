# trk: one tracker per user

**Design draft for review · 14 December 2026**  
**Scope:** product behavior, configuration, persistence, execution and migration. This is a proposal, not documentation for the current binary. Commands and TOML below describe the proposed interface.

> An issue belongs to the user. It can name one repository. Its type determines whether it must name one; its workflow determines how that repository is used.

## 1. Decisions

- Install once, by default in `~/.trk`. One SQLite database, one issue graph, one dashboard and one queue per installation. No service is required to track work.
- Issue IDs have **no prefix**. A repository name is never part of an issue's identity.
- **No repository is the default**, even in a checkout, a managed worktree or an agent session. There is no `--no-repo` flag. Use `--repo .` or `--repo PATH` to associate work.
- A repository does **not** need to be added, initialized or approved. When selected, its `.trk/config.toml` is trusted by default. No trust prompt, allowlist or onboarding command.
- A type may require, permit or prohibit a repository. Standard policies live in the standard bundle, not in CLI conditionals.
- Preserve the four-state lifecycle, attributed history, claim authority, named gates and evidence requirements. A repository is neither a workflow nor a new state.
- Migration is explicit. Installing or entering a checkout must never import an old database, start its workers or discard its history.

**Proposed details to review:** five-character IDs, a default filing type for each context, a single primary checkout as the source of repository configuration, and conservative offline migration. Notes areas follow the decisions they affect.

## 2. The experience

### 2.1 Install and file work

```sh
trk install
cd ~/Code/api

# No repository attached. The current directory is irrelevant.
trk create 'Compare embedded databases' --type research \
  --field question='Which database meets our latency target?' \
  --field scope='Compare SQLite and DuckDB on small local datasets.'

# Attach this checkout explicitly. No prior setup in api.
trk create 'Batch writes' --repo . --type change \
  --field scope='Group writes in one transaction.' \
  --field acceptance_criteria='One failure rolls back the entire batch.'

# Associate research with another repository without changing directories.
trk create 'Identify slow startup paths' --repo ../web --type research \
  --field question='What blocks first paint?' --field scope='Cold starts only.'
```

Suppose the IDs returned are `4kq7m`, `8md2x` and `0r9wh`. These are complete IDs, not suffixes.

```sh
trk dep add 4kq7m --blocks 8md2x
trk list                         # everything in this installation
trk ready                        # all ready work, across repositories
trk list --repo .                # only api
trk list 'repo=none'             # only unassociated issues
trk show 8md2x                   # same result from any directory
trk run 8md2x --dry-run --full   # resolves api, even from inside web
```

A dependency is an ordinary edge. A view filtered to `api` still shows that `8md2x` is blocked by `4kq7m`, even though the blocker is outside the view. Filtering never changes readiness.

### 2.2 Omission has one meaning per operation

| Operation | Without a repository selector | With `--repo PATH` |
|---|---|---|
| Create, including editor and follow-up creation | File without a repository | Associate the selected checkout |
| Discover types, fields or agent defaults | Use the user catalog | Use the effective repository catalog |
| List, search, ready, dashboard | Show all matching issues | Restrict the result set to that repository |
| Show, claim, run, wait, resume, close | Resolve the issue's stored association | No override; an issue ID is sufficient |
| Edit existing issue | Preserve association | Request an explicit reassignment |

Omission on edit does not erase information. `trk edit ID --clear-repo` explicitly detaches an eligible issue. This is a mutation, not a creation or filtering switch. `repo=none` is a query predicate; no `--all-repos` flag is necessary either.

A required type without a selector fails before writing anything, including when invoked from Git:

```text
Type 'change' requires a repository. Use --repo . or --repo PATH.
```

Never infer a repository from an epic, dependency, originating issue, title, URL, terminal, environment variable or agent's assignment. A managed agent filing related work must pass the intended path. A UI can offer a visible “Create in api” action; the ordinary creation form starts with “No repository”.

### 2.3 Defaults that work

The standard bundle currently defaults to `change`. If left untouched, bare `trk create` would fail in the new default context. Proposed standard defaults: `research` without a repository and `change` with one. `research` still asks for its question and scope. Do not manufacture answers or silently convert a requested change into research.

Allow compositions to declare `default_type` and `default_type_without_repository`. The latter falls back to `default_type` only if valid without a repository; otherwise require explicit type selection. Explicit `[issues]` overrides use the same rules. `trk fields` and the editor must select exactly the type creation would use. A custom catalog containing only Git work remains valid.

**Review — default filing:** Is research the right default, or should a bare command open a type picker / require `--type`? A generic personal task type would be a separate bundle decision.

**Notes:**

---

## 3. Storage and identity

### 3.1 Ownership of files

```text
~/.trk/
  config.toml                   user settings and active composition
  trk.db                        authoritative issues and operational state
  sessions/<run-id>/            session files and independent workspaces
  worktrees/<repo-id>/<id>/    managed Git worktrees by default
  checks/                       gate attempts, receipts and logs
  backups/                      consistent backups and import reports
  queue.log                     installation queue log

~/Code/api/
  .trk/config.toml              optional, trusted repository settings
  .trk/...                      optional manifests, prompts, handlers
```

`TRK_HOME` selects another installation for isolation or testing. Resolve it once to an absolute path. All managed subprocesses that use trk retain that installation. No upward database search, no silent creation on first read, no special relationship between the current Git root and the database. Explicit installation must work outside Git and without a launcher.

Keep the executable installation distinct from tracker initialization. Generate shared agent guidance once in a user-level location supported by the harness; expose the same guidance to managed sessions where necessary. Do not write into every checkout to make tracking work. Report stale project-local skill copies during migration.

### 3.2 Prefix-free issue IDs

**Proposal:** keep the existing lowercase base32 alphabet `0123456789abcdefghjkmnpqrstvwxyz`, generate five random characters and check uniqueness in the installation's write transaction. On collision retry with fresh randomness; lengthen after repeated collisions. Preserve leading zeroes. Store and transmit strings, never numbers. No separate numeric sequence, namespace or repository counter.

- Resolve canonical IDs exactly. Five characters are short enough to type. Do not offer partial matching initially: a later import must not change the meaning of yesterday's shorthand.
- Remove `[issues] prefix`, prefix derivation, `install --prefix`, prefix output and suffix-specific lookup. Strip obsolete settings during explicit configuration migration with a report, not during ordinary parsing.
- Show the repository in a distinct column or label. Do not encode it in links, dependencies or branch identity. A branch may use a fixed Git namespace such as `trk/8md2x`; the namespace is not an issue prefix.
- Plain five-letter words now resemble IDs. For clickable references in prose use an explicit form such as `#8md2x`, validate it against the database and avoid linking arbitrary words. CLI arguments and JSON still use `8md2x`.
- Preserve IDs across reassignment, repository moves, renames, archival and configuration changes. Import translation is described in §8.

**Review — ID shape:** Five random characters retain today's opaque IDs and avoid globally renumbering when sorting. Sequential integers are simpler to dictate but require a different allocator and a deliberate reference syntax alongside PR numbers.

**Notes:**

---

### 3.3 How trk knows a repository

A user supplies a path. The database remembers which checkout it denotes. This is bookkeeping, not a registration workflow.

| Entity | Relevant fields and invariants |
|---|---|
| Repository | Stable opaque ID, canonical primary root, Git common directory identity, optional display label, availability metadata. Distinct local clones remain distinct. |
| Issue | Existing fields plus nullable `repository_id` referencing the repository. No deletion cascade. Index by repository and state. |
| Run | Preserve issue, repository ID or null, resolved workspace, checkout identity, branch, launcher and authority at launch. |
| Accepted wait | Preserve the accepted execution context and evidence bindings. Never recompute a landing target from current settings. |
| Import mapping | Stable source identity, entity kind, old key, destination key, source snapshot fingerprint. Unique per source/kind/key. |

**Path resolution**

1. Resolve `.` and relative paths against the caller's directory. Resolve symlinks. Ask Git which working tree contains the selected path; subdirectories are fine. Reject nonexistent paths, bare repositories and non-Git directories for new Git associations.
2. Map a linked worktree back to its primary checkout. A nested independent Git repository or submodule resolves to itself. Two clones sharing an origin URL do not collapse into one repository. Local-only repositories need no remote.
3. Load the primary checkout's configuration, not a transient issue branch's copy. Determine the effective catalog and validate the request.
4. On a successful write, reuse or insert the repository record in the same transaction as the issue. A fields query, preview, failed create or empty list must not populate the database with unused repositories. Concurrent first uses converge on one row.

Labels default to the directory basename. Where two names coincide, show enough path to disambiguate; commands accept paths, not guessed names. `trk repo list` is an inventory of referenced checkouts, not an admission list.

A missing checkout does not erase the association or prevent global reads, history, dependency operations or access to other repositories. A launch needing that checkout fails with a repair hint. Never silently use the invoking directory. Offer `trk repo move OLD_PATH NEW_PATH` for explicit relocation, retaining the stable ID. Reject rebinding while live runs or executable waits rely on the old location. Detect conflicting paths and changed Git identity; require explicit repair rather than matching by remote URL. Never automatically move an existing worktree or rewrite accepted evidence.

**Review — selectors:** Start with paths only. Add short aliases later only if selecting a repository from another directory becomes cumbersome.

**Notes:**

---

## 4. Configuration and policy

### 4.1 Resolve exactly one context

```text
No repository:    built-in defaults → user manifest
With repository:  built-in defaults → user manifest → primary-root/.trk/config.toml
```

A new user installation can activate the existing standard local composition:

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"

[issues]
default_type = "change"
default_type_without_repository = "research"
```

A repository may simply add verification:

```toml
schema = 2

[run]
base = "main"
verify = "cargo test"
```

Or select GitHub delivery instead:

```toml
schema = 2
use = "std.compositions.github"

[imports]
std = "builtin:standard@1"
```

A missing repository manifest means inheritance. A present but invalid one is an error for operations requiring that catalog, not a request to launch with user defaults. Unassociated work ignores the checkout completely, even if invoked in a directory with a broken `.trk/config.toml`. Global reads do not compile every repository's catalog.

**Trust by default:** choosing a repository is sufficient to use its `.trk` configuration, whether tracked or ignored. No `repo add`, `--trust`, fingerprint approval or separate import of the configuration. This also applies to later launches and automation for associated work. A repository can supply executable verification, launcher or gate instructions through supported configuration. Treat it like running that checkout's build tooling. Parsing, discovery and previews must not execute those commands. Trust does not waive schema validation, role restrictions, or accepted gate bindings.

### 4.2 Keep the current composition model

- Settings follow the existing per-key precedence and replacement semantics. Installation location, database, supervisor ownership, backup policy and global capacity are user-only. Repository configuration may select base, verification, landing, type defaults, routes, compute and compatible profiles for that context only.
- A repository that omits `use` inherits the selected composition. One that declares `use` explicitly selects a composition, not a union of both catalogs. Resource references resolve in the declaring manifest's namespace. Imports remain explicit; no scanning directories for types or prompts.
- Keep single-parent `extends`, explicit binding replacement and complete replacement of authority-bearing objects. Do not concatenate argv, union tool privileges or merge unrelated named resources. Keep relative imports and prompt paths anchored to their original owners.
- Expose sources and overrides through `trk fields --verbose`, `trk whoami`, agent checks and run previews. Explain which repository, manifest, type, route, workspace and landing were chosen. Global `whoami` must not imply that the current directory selected a repository.
- Treat the TOML grammar, SQLite schema, CLI JSON schema and bundled API as separate versioned contracts. Update strict parsing and the machine-readable configuration schema together. Old clients must reject unsupported installation layouts instead of writing partial data.

### 4.3 Type policy

`repository` is a structural property of a type, not a named answer. Add it to type declarations and their provenance. It inherits through `extends`; a child can explicitly replace it.

```toml
# Illustrative declarations inside a bundle, not a complete composition.
[types.pr]
repository = "required"
fields = ["number", "objective"]

[types.research]
repository = "optional"
fields = ["question", "scope"]

[types.personal]
repository = "forbidden"
fields = ["objective"]
```

| Policy | No repository | Repository selected |
|---|---|---|
| `required` | Reject, suggest `--repo .` | Accept |
| `optional` | Accept | Accept |
| `forbidden` | Accept | Reject, suggest omitting `--repo` |

Proposed compatibility rule: an existing custom type with no declaration or inherited policy remains `required` until explicitly generalized. This preserves the old checkout assumption and avoids silently widening execution. Report the effective policy and origin. New standard types declare their policy explicitly. `pr` is an example of a custom contract; this design does not require adding it to the standard catalog.

### 4.4 Workflow compatibility

The type answers “may I file this work here?” The workflow answers “where does it execute and what must it deliver?” An agent or model override changes neither answer.

| Workspace | With a repository | Without one |
|---|---|---|
| `issue_worktree` | Isolated Git worktree | Invalid |
| `project_root` | Primary checkout | Invalid |
| `session_directory` | Isolated session scratch | Isolated session scratch |
| `repository_or_session` | Primary checkout | Isolated session scratch |
| `tracker_configuration` | Repository configuration target | User configuration target |

Keep existing workspace names where their semantics still fit. The last two are proposed additions. `tracker_configuration` identifies a narrow target, not permission to edit the entire containing directory. Use scratch as the process working directory for user-level configuration, with the allowed manifest paths provided explicitly.

Validate the **effective route** against every association permitted by the type. Reject an optional type bound only to `issue_worktree`; do not wait for its first unassociated launch. Branch delivery requires an issue worktree and a compatible landing. Notes and operations do not acquire a PR or merge recipe because the repository uses GitHub. Gates requiring repository identity cannot be accepted without it. A timer can work in either context.

| Standard contract | Policy | Expected behavior |
|---|---|---|
| `change`, `feature`, `bug`, `refactor`, `optimization`, `performance`, `cleanup` | Required | Isolated worktree, selected landing |
| `review` when explicitly routed | Required | Inspect the specified revision; no implicit approval or landing |
| `research`, `plan` | Optional | Read from the checkout or use scratch; record findings in notes |
| `ops` | Optional | Operational evidence, no branch landing; retain existing authorization rules |
| `trk_config` | Optional | Validate and change only the selected configuration scope |

**`trk_config` needs a real contract revision.** Its current instructions explicitly prohibit user-wide changes. With no repository, allow changes only to the user configuration and its authorized resources, never `trk.db`, runtime state, other repositories or trk source. With a repository, permit only its scoped configuration, preserve existing primary-checkout/base checks and commit rules for already tracked files. Never commit user settings. Check the affected catalog and representative previews; report which contexts were checked and which were unavailable. Shared changes may affect multiple repositories. Do not substitute a global edit when a repository-local override is missing.

**Review — user configuration:** Should a user-wide change require passing checks for every known checkout, or report unavailable checkouts and validate only those accessible? Proposed: require user checks plus all accessible affected catalogs; report omissions explicitly.

**Notes:**

---

## 5. Issue lifecycle and graph

### 5.1 Creation and edits

All creation surfaces use the same core operation. Resolve the requested context, active catalog and type; check association policy and named answers; validate epic and edges; then atomically persist association, issue, answers, history and edges. Failures leave no partial issue or repository registration. `trk fields --type TYPE --json` returns the selected policy alongside its existing ordered field list, even when a required selector is missing.

Reassignment is explicit. Permit it only for open, unclaimed work with no retained execution resources requiring the old checkout. Validate the destination catalog, selected type, answers and workflow. When the type or required fields change, require a complete compatible answer set in the same edit. Reject an invalid detach or move without partial writes. Record previous and new repository IDs and catalog origin in an attributed event. Do not rewrite historical runs or notes.

An unrelated title edit or historical read must not require today's type to still exist. Existing issues retain saved answers, filing-time field order, labels and provenance. A removed route prevents a new launch; it does not erase the issue or trigger a substitute role.

### 5.2 One graph

- Epics are installation-wide. One epic can group research, API work and frontend work. No automatic epic per checkout. Preserve current archival behavior.
- Dependencies can connect any issues in this database. Detect cycles across repositories in the same transaction. Preserve `all` and `any`, done-only satisfaction, reopening and priority ordering.
- Cross-database `path:issue-id` is not part of the new live dependency model. Retain source-qualified migration lookup for historical references (§8). No background federation or reading another installation while computing readiness.
- Claims, leases, waiting, wake budgets and closure remain issue-local. A filtered dashboard cannot change ownership. Database-wide lease expiry must use the stored lease, not the settings of the command's current directory.

## 6. Execution, queue and user interfaces

### 6.1 Runs and workspaces

Resolve an existing issue globally, then use **its** association. Compile the selected plan before reserving resources. A missing repository, invalid catalog or incompatible workspace must never cause a fallback to another checkout or the user's home directory.

Pass an explicit installation identity, managed actor and run identity to the harness. Prompt context includes `issue.repository` as an object or null, an actual workspace path and a separate configuration target where appropriate. Do not invent `project.root`, `base`, branch or remote values for unassociated work. Update shared prompts, roles, contracts, templates and skill examples that currently assume a primary checkout. Guards around optional data must be exercised in previews.

An unassociated research session starts in a dedicated scratch directory, not `~`, `~/.trk` or the caller's directory. It can record notes and links, wait on an eligible timer or finish normally. A repository-changing session creates a worktree against the selected checkout's configured base. Store actual paths and launcher identity for recovery and cleanup. A later `cd`, config edit or checkout rename cannot retarget the run.

### 6.2 Scheduling and cleanup

One human-controlled queue supervisor owns the installation. Each due wait carries its own accepted identity, handler, inputs, schedule and execution context. Do not apply whichever repository's verification command or launcher profile happened to start the queue. Manual waits never execute.

For the first cut, keep serial gate execution across the installation to preserve existing recovery guarantees. This means one slow verification can delay unrelated repositories. The database and accepted execution records must distinguish repository identity so later concurrency can serialize publication per physical Git repository, not per display name. Never hold a SQLite write transaction while an external command runs.

Worker definitions from the user catalog can query global ready work. A repository-defined worker is implicitly limited to that repository, even for an unfiltered query. Scope worker identity, saved destinations and launcher bindings to prevent two `default` workers or same-named profiles from borrowing each other's resources. Installing, importing or merely reading a repository must not start its workers. Preserve human-only start and stop authority.

Garbage collection uses the recorded run/worktree owner and stable repository identity. Never derive a deletion target solely from an issue ID or today's default worktree path. Missing or mismatched checkouts cause a reported skip, not removal from a guessed location. Imported artifacts are historical, not automatically collectible.

### 6.3 Clients and output

Expose canonical `id` and nullable `repository` separately. Example projection:

```json
[
  {"id":"4kq7m","type":"research","repository":null},
  {"id":"8md2x","type":"change","repository":{"id":"r17","name":"api","root":"/work/api"}}
]
```

Use the same semantics in CLI, editor, dashboard JSON, terminal UI, Herdr panels, agent skills and integrations. Add repository filters, a compact repository column, and a deliberate “No repository” choice. Show paths on inspection or name collision. Grouping must not hide dependencies or switch the database. Update client schemas, snapshot change detection, completion, launch previews and error hints; do not leave consumers parsing the first hyphen of an ID.

## 7. Architecture boundaries

Replace the old assumption that project root, tracker directory, configuration and workspace can be derived from one another. Pass distinct values for the installation, optional checkout, resolved catalog and actual execution workspace.

| Area | Responsibility |
|---|---|
| `trk-core` | Stable IDs, nullable association, core policy checks, catalog compatibility, transactions, graph, queries, history, import mappings and invariants |
| `trk-cli` | Home/path resolution, Git discovery, selectors, installation, migration orchestration, process ownership and presentation |
| `trk-agent` | Context-aware plan rendering, harness inputs, workspace and authority instructions |
| Standard bundle | Type policies, default selection, routes, prompts, deliverables and landing bindings |
| Integrations | Consume canonical IDs and structured repository data; never rediscover issue ownership from cwd |

Do not introduce a generic “project” parent just to represent no repository. Do not add per-type dispatch to Rust. Do not replace one SQLite database with a collection of attached project databases. Do not add network synchronization or a mandatory daemon.

## 8. Migration from project installations

### 8.1 Separate importing from upgrading

A schema upgrade changes one database in place. This operation combines independent histories into a new identity space. Use a dedicated importer with explicit sources, a reviewable plan and an offline cutover. Never scan the home directory for databases. A configuration-only `.trk/` is normal and is not an import source.

Proposed interface:

```sh
trk install
trk import plan ~/Code/api ~/Code/web --output ~/trk-review
trk import apply ~/trk-review/plan.json
trk import verify ~/trk-review/plan.json
trk import activate ~/trk-review/plan.json
```

`plan` writes only to a new review directory. `apply` builds a separate candidate, not the live database. `verify` compares it with its inputs. `activate` is a deliberate human cutover. Support a single source, a batch, and later additions to a populated installation without replacing earlier imports. Every plan names its exact destination and records whether that destination already contains work.

`trk install` on a machine with older settings must inventory the effective `$TRK_USER_DIR`, XDG or `~/.config/trk` configuration and present a conversion plan. Do not assume it was empty or overwrite an existing `~/.trk`. An inherited legacy `TRK_DIR` or explicit old `--dir` must produce an actionable migration diagnostic rather than silently redirecting writes. Update scripts and generated skills to use the new installation selector.

### 8.2 Inventory and preflight

For each supplied path identify the real database, project root, Git primary checkout if present, configuration graph, launcher profiles, worktrees, session directories and evidence files. Detect two paths naming the same source. Record a stable source token in the migration manifest and destination ledger; use it with a consistent snapshot fingerprint. Path alone is not identity. A copied or relocated source that looks like an earlier import must be reconciled explicitly, not imported twice.

Read supported SQLite versions and schema shape from the migration code, not assumptions about a particular release. Apply supported forward migrations to copies only. Refuse unknown, newer or retired layouts with compatible-tool guidance. Treat storage and TOML versions independently. Validate foreign keys, integrity, lifecycle invariants, blocker cycles, unresolved external references and known evidence formats before conversion.

The plan reports counts by state, ID mappings, repository and epic conflicts, configuration differences, live ownership, pending gates, unrecognized resources, required operator decisions and proposed filesystem actions. A plan produced while work is live is for inspection only. Refresh after quiescing; a stale plan cannot activate.

### 8.3 Source association rules

- **Ordinary Git project:** associate its imported issues with its checkout by default, including historical research and configuration work. Existing work had project context; new filing defaults do not retroactively strip that context.
- **Multiple trackers in one checkout:** report every distinct root and catalog. Never silently collapse nested project overrides. Require an explicit reconciliation of conflicting configuration, working subdirectories and routes before activation. Retain source provenance even when the operator selects one shared checkout.
- **Non-Git tracker:** preserve issues, answers and history with `repository_id = null` unless the operator maps them to a real checkout. Report active types requiring a repository and project-specific catalogs. Require an explicit mapping or reviewed type/config conversion for work that must remain runnable. Do not fabricate a repository or reinterpret a branch deliverable as notes. Closed historical records remain readable without retroactive revalidation.
- **Missing checkout:** allow inspection and archival mapping. Never attach by matching basename or remote alone. Unresolved operational associations block activation until explicitly resolved.

### 8.4 IDs, references and history

Allocate fresh prefix-free canonical IDs for **all** imported issues. Do not just strip the prefix: `api-4kq` and `web-4kq` can coexist, and even identical full IDs may occur in different trackers. Reserve the mapping in the reviewed plan, accounting for existing destination IDs. Reusing the same approved plan must yield the same mapping or fail if an input changed.

| Source | Original | New ID |
|---|---|---|
| api | `app-4kq` | `8md2x` |
| web | `app-4kq` | `0r9wh` |
| web | `web-4kq` | `4kq7m` |

Provide a dedicated translation command, for example `trk import lookup app-4kq --source api`, and export a machine-readable mapping. If a source is omitted and multiple records match, list candidates and fail ambiguity. These are historical lookups, not permanent prefix parsing in every CLI operation. A note viewer can resolve an old reference using its recorded source; the note itself remains unchanged.

| Data | Required handling |
|---|---|
| Issues and content | Preserve state, reasons, timestamps, creators, difficulty, tags, named answers, labels, order, legacy descriptions and filing provenance. |
| Dependencies, links, follow-ups | Translate structured keys through the mapping. Resolve qualified edges only against supplied or already imported sources; never drop a blocker to make work ready. |
| Epics | Preserve memberships and archival state. Same spelling does not imply same meaning. Propose distinct names on collision; merge only by explicit decision. |
| Actors, harnesses | Reuse genuinely identical identities. Report conflicting delegation or session metadata rather than arbitrarily choosing one. |
| Claims, runs, event sequences | Allocate destination keys as needed. Remap relational and known structured references, including claim/run cycles, amended notes and delivery references. Preserve per-source event order, original timestamps and authorship. |
| Historical snapshots and receipts | Retain original bytes, identifiers, evidence context and source namespace. Resolve references through provenance; do not edit signed or hash-bound material, invent receipts or grant replay authority. |
| Runtime settings and resources | Reconcile named workers, launcher destinations, saved views, queue settings, profile bindings and location-dependent paths. Never import PID locks, process ownership or enabled automation as live authority. |
| Search and derived state | Rebuild indexes from imported content. Recompute readiness and compare with the source, explaining any operator-approved graph changes. |

Retain original event payloads as source evidence when translating structured historical fields. Text answers, notes, URLs, Git branch names, commit messages and external PR text are not search-and-replace targets. An unknown structured format that could alter authority or graph semantics is a migration blocker, not a best-effort rewrite.

### 8.5 Configuration conversion

Preserve effective behavior first. Present common user settings as candidates for consolidation; do not promote one project's machine settings to all repositories by accident. Preserve differences as explicit repository overrides. Remove issue prefixes and convert project-local database/worktree assumptions. Show before/after effective types, defaults, landing, verification, launcher, worker selection and affected templates.

Keep custom manifests, prompt includes, handlers and relative paths anchored to their declaring files. A repository's existing `.trk/config.toml` may remain in place after review. Separate runtime files from configuration: archiving an entire `.trk` directory blindly could remove the very configuration the new installation needs. Stage changes to tracked files for review; never auto-commit them. Do not quietly switch an obsolete custom route to standard. Validate effective catalogs and compare representative dry-run plans without launching agents or running handlers.

### 8.6 Offline cutover and recovery

1. **Quiesce all participating installations.** The operator stops supervisors, observers and workers, finishes or normally releases active claims, resolves recoverable sessions and executable waits, and reconciles interrupted publication. Unowned manual waits may remain. Never clear locks in SQL, manufacture completion or detach live authority.
2. **Back up complete trackers and destination.** Use SQLite's consistent backup mechanism, not a copy of the main file while WAL data may exist. Archive configuration, resources, receipts, required runtime files and compatible binaries. Record hashes and exact source paths.
3. **Build offline.** Start from a consistent destination copy or fresh schema. Import using the reviewed mappings and transactions. Keep artifacts staged separately. Record the import ledger and completion report only after success. Do not activate partial output.
4. **Verify.** Require integrity and foreign-key checks, counts by entity and lifecycle state, one-to-one mappings, valid graph, preserved note amendments, claim/state equivalence, historical evidence readability, search results and representative launch previews. Verify both previous destination work and new sources. No live gates, workers or launches during validation.
5. **Activate under exclusive maintenance.** Recheck source and destination fingerprints. Abort on drift. Use a recoverable cutover journal for filesystem changes across volumes, preserve the old destination and SQLite companions, and switch to the verified candidate. Retire old runtime databases from active discovery without removing configuration. Never leave two writable trackers enabled for the same migrated work.
6. **Smoke-check before resuming writes.** Inspect global and per-repository views, old ID lookup, notes, edges and dry runs. Re-enable automation explicitly, not from imported enabled bits. Preserve old archives and the mapping report.

A repeated import of an unchanged source reports the existing import and makes no changes. A changed previously imported source is a divergence, not an invitation to append duplicates. Reject it with a reconciliation report. No ongoing synchronization or dual writes.

**Rollback:** before new writes, restore the previous destination and original project layouts from the journal and archives, using compatible binaries. After new writes, do not roll back by overwriting the active database: freeze it, preserve a new backup and reconcile the delta explicitly. An interrupted activation must offer a deterministic resume or restore operation before ordinary commands can mutate state.

**Review — historical references:** Is the explicit lookup command plus source-aware note links sufficient, or should `show` alone also accept an unambiguous historical ID? Proposed: keep normal CLI identity parsing prefix-free.

**Notes:**

---

## 9. Acceptance scenarios

These are observable requirements for the future implementation, not results from the current binary.

| Scenario | Expected result |
|---|---|
| Install outside Git; file research from inside two unrelated checkouts | Same database, both issues unassociated; neither checkout modified |
| File a required type without `--repo` inside a valid Git checkout | Helpful error, no issue, event, claim or repository row |
| First `--repo .` in a checkout containing `.trk/config.toml` | Local configuration applies immediately; no setup, approval or project database |
| Select a forbidden type with a repository | Rejected atomically; omission works |
| Bad repository manifest; run unassociated work in that checkout | Unassociated work succeeds; explicitly selected broken catalog reports its source |
| Use a symlink, subdirectory and linked worktree; then another clone | First three resolve to one identity; separate clone remains distinct |
| Launch an API issue from the web repository | API catalog, base, worktree and landing; no web configuration leakage |
| Launch unassociated research or configuration work | Dedicated scratch; no invented Git root or branch; correct configuration authority |
| Edit title, then detach required work, then change type and detach atomically | Title preserves association; invalid detach fails; compatible combined edit succeeds |
| Cross-repository cycle, `all`/`any` blockers, reopening and filtered views | Same graph invariants and readiness everywhere |
| Generate an ID with a leading zero or force a collision | String round-trips unchanged; collision never overwrites or aliases another issue |
| Rename a repository, remove its checkout or make its catalog unavailable | History stays readable, no automatic retargeting, unrelated work unaffected |
| Import two identical old IDs, same-named epics and overlapping integer keys | Distinct canonical IDs, traceable mappings, correct edges and note amendments |
| Import already-imported, changed or unsupported sources | Unchanged is idempotent; changed or unsupported input refuses without data loss |
| Source has live session, executable wait or unresolved publication | Inspection possible; activation blocked; no side effect replayed |
| Interrupt import or activation, or change destination after planning | No partial writable installation; verified restore/resume or stale-plan refusal |
| Inspect an imported manual wait and historical completion receipt | No new claim or executable handler; original evidence and attribution preserved |

## 10. Delivery sequence

1. **Separate contexts.** Untangle storage, configuration, checkout and workspace. Inventory every use of prefixes, project-local locks, launcher identity, `TRK_DIR` and prompt assumptions. Design migration fixtures and identity mappings here.
2. **Change the core.** Introduce prefix-free IDs, repository association, graph queries, typed policies and transactional validation. Exercise fresh and imported identities together.
3. **Make unassociated work real.** Ship user initialization, explicit selectors, trusted configuration overlays, standard workflows, role revisions and context-aware previews together. No hidden fake project.
4. **Move operational ownership.** Update queue, workers, launcher bindings, recovery, cleanup, dashboards and integrations against one installation. Preserve serial landing safety.
5. **Prove migration before changing the default.** Rehearse multiple real-world shapes on copies, including populated destinations, non-Git projects, conflicts and interrupted cutovers. Publish the migration and rollback procedure with the release.
6. **Cut over cleanly.** Remove legacy runtime discovery, prefix settings, cross-database query paths and obsolete generated guidance. Retain only explicit offline import and historical translation tools.

## Review summary

- [ ] Five-character exact IDs and explicit historical lookup
- [ ] `research` / `change` defaults, or explicit type selection
- [ ] Path-only repository selectors and primary-checkout configuration
- [ ] Type policy inheritance and workspace compatibility
- [ ] Scope of user-wide configuration changes and validation
- [ ] Serial queue initially versus parallel independent repositories
- [ ] Non-Git and nested-project migration decisions
- [ ] Offline cutover, recovery and acceptance criteria

**Other notes / decisions:**

---

### Current design references

Paths relative to the trk source checkout, for comparing the proposal with today's behavior:

- `docs/design.md` — lifecycle, ownership, state model, discovery and trust boundaries.
- `CONFIG_MODEL_SPEC.md` and `docs/config-schema-2.md` — responsibilities, manifest activation, inheritance and strictness.
- `bundles/standard/{contracts,compositions,workflows,gates}.toml` — existing type, route, workspace and receipt contracts.
- `bundles/standard/prompts/workflows/{notes,project_configuration}.md.j2` — project-root assumptions and current restrictions on configuration changes.
- `crates/trk-core/src/schema.sql` — source keys, singleton operational state, event history, claims, runs and accepted evidence.
- `docs/install-upgrade.md` — existing copy migration, offline admission and operator cutover precedent.
