# Filing and maintaining issues

Read only for this task. The [common safeguards](../SKILL.md) still apply; this reference grants no additional authority.

## Orient

```bash
trk whoami --json                         # actor, project directory, database, id prefix
trk list 'state=open' --json                # open issues in this project
trk list 'state=waiting' --json             # waiting issues
trk show <ID> --json                      # content, notes, blockers, claim, waiting, derived
trk show ../api:api-4kq --json             # issue in an explicitly named local project
trk log <ID> --json                       # every change and note, attributed
```

`trk ready` lists open issues whose blocker mode is satisfied, ordered by priority (P0 urgent, P1 high, P2 normal, P3 low), then oldest first. `all` (default) requires every incoming blocker to finish as done; `any` requires one. Only `closed` with `close_reason: "done"` counts, never abandoned or waiting. No blockers satisfies either mode. Reopening a done blocker recomputes readiness; satisfying `any` does not mutate sibling blockers.


`trk show path:issue-id` selects an explicit local tracker; bare IDs and unique
suffixes stay local, and `.:ID` selects the same project. Relative paths start at
the primary Git checkout root (the project root outside Git), not the invocation
directory or issue worktree. Qualified reads snapshot the database and WAL under
file locks without creating or changing target files or upgrading its schema.
An active writer can return `busy`: retry after the transaction finishes.
With no WAL-index file, snapshot locking needs read/write database permission,
but never writes target bytes. Missing projects, installations and issues report
errors; never install another project's tracker implicitly.

## Create

Creation requires the selected catalog type's named nonblank text answers
via repeated `--field name=text`. To discover required fields without creating an
issue, run `trk fields --type TYPE --json` (omit `--type` for the effective
default). The result includes ordered `fields` and their `origin`; an empty list
requires no answers. Write enough context to start cold.

Use the session's agent actor for all agent-issued commands, including when a
human asks you to create work. Establish that actor first in unmanaged sessions
as described above; the configured human fallback is not an agent identity.
Keep managed `TRK_ACTOR` intact and never substitute `--as human:...`, unset an
inherited identity or change actors to evade a refusal. Autonomous follow-ups use
ordinary `trk create` too.

Schema-2 creation examples (using the established agent actor):

```bash
trk create "Add claim leases" --json -p P1 --type change \
  --field scope="Expire crashed agents' claims before writes." \
  --field acceptance_criteria="Expired claims become available without stealing live leases."

trk create "Fix login timeout" --json --type bug \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out."
```

`trk edit ID --field name=text ...` replaces the complete answer set. Supply
`--type TYPE` and every target field together for an atomic type change.
Titles stay separate; `-d` cannot replace named answers. Field values are literal
text, including newlines, `@` and further `=` signs. `trk show` uses saved labels
and order. Unrelated legacy edits preserve descriptions; a complete named-answer
edit explicitly converts a legacy issue in schema-2 mode.

`--blocked-by ID` and `--blocks ID` add blocker edges at creation. `--blocker-mode all|any` selects the new issue's incoming policy (default `all`); `trk edit <ID> --blocker-mode any --json` changes only that issue's policy. Existing issues migrate to `all`; abandoned blockers that previously counted may make open issues no longer ready.

Difficulty is an optional authored estimate, independent of urgency: use
`--difficulty small|standard|hard` on create or edit, and `trk edit <ID>
--clear-difficulty --json` to remove it. Omission leaves it unset on create and
unchanged on edit. Set it only when justified; never infer or default to
`standard`. JSON uses null for absence; create and set events retain actor
attribution. Difficulty does not change ready ordering or authority. In schema-2
projects it selects launch compute through project/composition bindings; both
standard compositions use small → light, standard → normal, hard → deep,
unset → normal without storing an estimate. Legacy launch behavior is unchanged.
Later issue/config edits affect later runs, never retune an existing session.

Standard schema-2 compositions activate `change` (default), `feature`, `bug`,
`refactor`, `optimization`, `performance`, `cleanup`, `research`, `plan`, `ops`,
and `trk_config`. The first seven use implementer/repository-change; research and
plan use researcher/planner with notes delivery; ops uses operator/service-operation;
trk_config uses its scoped project-configuration workflow. Only repository changes
receive landing recipes. Review/reviewer are public exports, not active routes.
Local landing verifies the combined result before merging; empty `[run] verify`
skips verification, not merging. GitHub landing waits on a PR without granting
authority to merge. Non-branch workflows receive neither recipe.

Types come from the active composition/catalog, not directory discovery.
Inspect required text fields with `trk fields` as above. Removing a definition
does not prevent historical reads; it never authorizes a silent fallback route.

## Epics

Epics are optional, curated themes, not an automatic grouping for every issue.
Before creating an issue, run `trk epic list --json` and read the active names and
descriptions. Assign `--epic NAME` only when an existing epic genuinely fits;
omit it when none fits. Never invent an epic to file an issue. Epic creation is
rare: use `trk epic create` only when the user explicitly requests a new epic.

```bash
trk epic list --json                         # active epics, descriptions and issue counts
trk create "Add claim leases" --epic reliability --json --type change --field scope="Expire crashed agents' claims." --field acceptance_criteria="Live leases remain claimed."
trk edit <ID> --epic reliability --json     # assign an existing active epic
trk edit <ID> --clear-epic --json           # remove membership
trk epic list --all --json                   # also show archived epics
trk epic create reliability -d "Service reliability work" --json  # only on user request
trk epic rename reliability resilience --json
trk epic archive resilience --json         # keep existing members; reject new assignments
```

Unknown or archived assignments return `invalid_field`, active names in
`error.allowed`, and a hint to choose an existing epic or omit it. `trk show`
exposes membership. `trk create --epic NAME` assigns an existing epic. Session briefings include membership and the active epic menu, also
available as `issue.epic` and `epics` in prompt template context.

## Blockers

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
