# Filing and maintaining issues

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Orient

```bash
trk whoami --compact --json               # actor, tracker home, database
trk list 'state=open' --json              # open issues across the installation
trk ready --repo . --json                 # ready work in this checkout
trk list 'repo=none state=waiting' --json  # independent waiting issues
trk show <ID> --json                      # content, notes, blockers, claim, waiting, derived
trk import lookup app-4kq --source TOKEN --json  # historical ID, exact import token
trk log <ID> --json                       # every change and note, attributed
```

`trk ready` lists open issues whose blocker mode is satisfied, ordered by priority (P0 urgent, P1 high, P2 normal, P3 low), then oldest first, then ID. `all` (default) requires every incoming blocker to finish as done; `any` requires one. Only `closed` with `close_reason: "done"` counts, never abandoned or waiting. No blockers satisfies either mode. Reopening a done blocker recomputes readiness; satisfying `any` does not mutate sibling blockers.

Use complete, exact IDs as strings, preserving any prefix and leading zeroes. Changing directories
does not select another tracker. `trk show path:ID` is unsupported; for imported IDs only,
use `trk import lookup OLD_ID --source TOKEN --json`, then pass the returned
`id` to `show`. Use the exact token from the import report, not a path or basename.
Never change homes or install implicitly to resolve a missing ID.

An ambiguous lookup returns `error.candidates`; check the source before choosing.
In prose, `#04kq7` is a read-only mention, not an edge or a link to an artifact.
`trk show ID --mentions --json` resolves known mentions without rewriting history.

## Repository selection and relocation

There is no registration step. Omit `--repo` on creation for independent work,
even inside Git. To associate a checkout, pass a path, not a label, remote or
repository ID. Relative paths start at the caller's directory. Symlinks,
subdirectories and linked worktrees identify the primary checkout; independent
clones, nested repositories and submodules have separate identities. Use a
non-bare Git working tree. No remote is needed for a local association.

`trk whoami --repo PATH --json` inspects the selected catalog. Its `repository.id`
can be null before first use. Discovery and dry runs do not register a checkout.
`trk repo list --json` inventories recorded checkouts, including missing ones.
Use `primary_root` to distinguish duplicate names. Selection trusts the primary's
optional `.trk/config.toml`, including ignored files and executable settings.
See [configuration](configuration.md) before running unfamiliar work.

`trk edit ID --repo PATH` switches or attaches **one issue**. `--clear-repo`
detaches; omission preserves the association. Moves require open, unclaimed
work with no conflicting retained execution resources. Discover fields in
the destination, not the old checkout. For example, if the actual task changes
from implementation to independent research, preview the combined change:

```bash
trk fields --type research --json
trk edit <ID> --clear-repo --type research --dry-run --json \
  --field question="What limits offline queries?" --field scope="Compare published limits."
```

Review the result before applying without `--dry-run`. A rejected edit changes
nothing. IDs, earlier runs and notes survive reassignment.

A missing checkout does not erase issues, history or edges. Do not substitute
the caller's checkout. After a physical relocation, `trk repo move OLD_PATH NEW_PATH`
updates the recorded path of the **same checkout** for all its issues, not a copy
or clone. The old primary path must be absent, Git identity must match and live
ownership, executable waits or cleanup can block the operation. Never use it
to retarget a session or rewrite accepted evidence.

## Filing and difficulty

See the [common create/edit path](../SKILL.md#create) for required answers, examples and answer replacement.

Difficulty is an optional authored estimate, independent of urgency: use
`--difficulty small|standard|hard` on create or edit, and `trk edit <ID>
--clear-difficulty --json` to remove it. Omission leaves it unset on create and
unchanged on edit. Set it only when justified; never infer or default to
`standard`. JSON uses null for absence; create and set events retain actor
attribution. Difficulty does not change ready ordering or authority. Launch
compute follows the effective bindings. Both standard compositions map
`small` → `light`, `standard` → `normal` and `hard` → `deep`. Unset uses
the effective default without storing an estimate. Inspect the actual plan.
Later issue/config edits affect later runs, never retune an existing session.

Standard schema-2 compositions activate `change`, `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven use `implementer` / `repository_change`;
research and plan use `researcher` / `planner` with notes delivery; ops uses
`operator` / `service_operation`; `trk_config` targets only the selected manifest.
The first seven and explicitly routed reviews require Git. The other four allow
either context. Without a repository the default is `research`; with one it
is `change`. Only repository changes receive landing recipes. Review/reviewer
are not active by default.
Local landing verifies the combined result before merging; empty `[run] verify`
skips verification, not merging. GitHub landing waits on a PR without granting
authority to merge. Non-branch workflows receive neither recipe.

Types come from the active composition/catalog, not directory discovery.
Inspect required text fields with `trk fields` as above. Removing a definition
does not prevent historical reads; it never authorizes a silent fallback route.

## Epics

Epics are installation-wide, optional, curated themes. One can span several
repositories and independent work. `trk epic list --repo PATH --json` or
`trk epic list 'repo=none' --json` filters member counts, not the epic's scope.
Before creating an issue, run `trk epic list --json` and read the active names and
descriptions. Assign `--epic NAME` only when an existing epic genuinely fits;
omit it when none fits. Never invent an epic to file an issue. Epic creation is
rare: use `trk epic create` only when the user explicitly requests a new epic.

```bash
trk epic list --json                         # active epics, descriptions and issue counts
trk create "Add claim leases" --repo . --epic reliability --json --type change --field scope="Expire crashed agents' claims." --field acceptance_criteria="Live leases remain claimed."
trk edit <ID> --epic reliability --json     # assign an existing active epic
trk edit <ID> --clear-epic --json           # remove membership
trk epic list --all --json                   # also show archived epics
trk epic create reliability -d "Service reliability work" --json  # only on user request
trk epic edit reliability -d "Updated reliability scope" --json  # --description also works
trk epic rename reliability resilience --json
trk epic archive resilience --json         # keep existing members; reject new assignments
```

Unknown or archived assignments return `invalid_field`, active names in
`error.allowed`, and a hint to choose an existing epic or omit it. `trk show`
exposes membership. `trk create --epic NAME` assigns an existing epic. Session briefings include membership and the active epic menu, also
available as `issue.epic` and `epics` in prompt template context.

## Blockers

One installation has one dependency graph. Use exact IDs even when the issues
belong to different repositories or none. Add real prerequisites, not preferred
ordering. Cycles are rejected across the entire graph. Filtering does not remove
outside edges or change readiness. `trk show ID --json` exposes each neighbor's
own `repository` object or null.

```bash
trk dep add <BLOCKER> --blocks <BLOCKED> --json    # add an incoming blocker; readiness follows BLOCKED's all/any mode
trk dep remove <BLOCKER> --blocks <BLOCKED> --json
```

## Links

```bash
trk link <ID> https://example.com/org/repo/pull/12 -l "PR #12" --json   # shown on the dashboard row; same URL again changes the label
trk unlink <ID> https://example.com/org/repo/pull/12 --json
```

A link points at what the work produced. trk only stores and shows it.
