# trk

A local issue tracker and agent launcher in one Rust binary. Each project has its own SQLite
database in `.trk/`; humans and agents use the same CLI and agents share the trk skill, and `trk run [ID]` starts
an agent session on one issue through a named launcher profile (Rex, Herdr, `hc`, or tmux). See [Design and state machine](design.md) for the model.

An issue has a title, named text answers (or a legacy description), notes, a priority, an optional difficulty, a required type (selected by the effective configuration default unless explicitly supplied), an optional epic, a blocker mode (`all` by default), and one of four states:

```
open → claimed → closed
                → waiting → closed   its condition passed with on_pass close, or a human closed it
                          → claimed  condition wake, human CLI resume, or eligible same-session chat resume
                          → open     no live session, wake delivery failed, or a human reopened it
```

A turn ends by closing the issue, releasing it back to **open** for another session,
or leaving it **waiting**: the work is done once something outside the session happens
(a merge, a review, a decision). Choose a manual wait for a human decision or an
eligible named gate. `trk queue run` executes due gates; manual waits never execute.

The standard `local` and `github` compositions select `change` with a repository
and `research` without one. Override these with `[issues] default_type` and
`default_type_without_repository`. Research requires an actual question and scope;
never invent answers or silently turn a requested change into research. A custom configuration with
no effective default requires an explicit `--type`; importing standard alone
does not establish a global catalog default.

## Quick start

Replace `orch-4kq` below with the ID returned by the first `trk create`.

```sh
cd ~/src/orch && trk install               # .trk/ with the database and config; ids are orch-…

trk create "Add claim leases" -p P1 \
  --field scope="Expire crashed agents' claims." \
  --field acceptance_criteria="Expired claims become available; live claims stay owned."
trk create "Enable leases in prod" --blocked-by orch-4kq \
  --field scope="Enable claim leases in production." \
  --field acceptance_criteria="Production uses the verified lease policy."
trk ready                                   # open, with the issue's blocker mode satisfied
trk claim orch-4kq                          # open → claimed; records the worktree
trk note orch-4kq "Lease expiry is processed at the start of every write"
trk close orch-4kq -m "Merged in 9f2c1e0"   # or leave it waiting, below
trk log orch-4kq
```

Managed agents are optional. For prerequisites and the qualified path from a first
tracked run through local landing, see [your first managed run](first-managed-run.md).

Add `--run` to a valid `trk create` command to create an issue and
immediately launch its agent, equivalent to `trk run <new-ID>` with default routing
and launcher settings. It returns the run result (JSON `data.issue` is the new ID).
`--run` cannot be combined with `--dry-run`. If launching fails, the issue stays saved
and the error identifies it. Fix the cause, then inspect `trk show <ID> --json`
(`state`, `derived.ready`, and the claim's `host`, `launcher` and `terminal`).
Herdr preflight failures proven to precede any creation request (including ambiguous
project spaces) report `not_launched`, record the failed run, and release that run's
claim and any worker slot. Fix the preflight cause and retry; no reap or manual
release is needed. Concurrent replacement claims and newer run generations are preserved.
An unconfirmed Herdr creation or invalid `start_output = "json"` address retains the
claim because a session may already be running. The recorded terminal may still be
the generated name rather than the actual address: inspect the launcher on the
recorded host directly, and use `trk attach <ID>` if the address is usable.
If the session exists, continue there instead of launching another. Release a retained
claim only after confirming no session is running. Retry with `trk run <ID>` only
after the issue is open and ready (`derived.ready` is true); force/reopen is not
unconditional recovery for an uncertain launch.
Herdr launch errors include `run_id` and `launch_outcome` (`not_launched` or
`unconfirmed`). For an uncertain creation, inspect `trk show <ID> --with runs,claims --json`,
`trk sessions --json`, `herdr-app ls`, and `hc ls --json` on the recorded host before
reconciling ownership. Do not blindly retry, reopen a claimed issue, or have a completed
managed session reacquire its old authority.

Every command takes `--json` (or `--format pretty|json|jsonl`). Scripts should always pass `--json`;
JSON output is the versioned API (`schema_version: 10`), and errors use the same envelope with a
stable `code`, a `hint`, and exit codes 1–5.

`trk show ID` is concise by default in both pretty and JSON output. Use
`trk show ID --verbose --json` for detailed content origins, routing provenance
and frozen launch plans. Ordinary routing decisions remain in the default view;
`--with events` still returns the unchanged event timeline.
`--with runs` selects durable run and claim history, as do `--with claims` and
`--with all`. `trk runs ID` also reports run history, including runtime status.

Pretty output colors priorities consistently (P0 red, P1 yellow, P2 cyan, P3 dim) and states
(open green, claimed yellow, waiting cyan, closed dim green). Full issue details (`trk show` and
other commands displaying an issue) use bold cyan IDs and section headings, green ready indicators,
and yellow blocked and condition-due indicators. Metadata, timestamps, and field labels
are dimmed; description and note bodies retain their existing rendering. Labels and state glyphs
remain present without color. ANSI styling is enabled only for pretty output on a terminal;
`NO_COLOR` or `--no-color` disables it, and piped output is unstyled. JSON and JSONL output never
contain ANSI styling.

## Required text fields

Schema-2 projects require one nonblank answer per field of the selected type.
Discover fields without creating an issue; omit `--type` to inspect the project default:

```sh
trk fields --type bug
trk fields --json
trk create "Fix login timeout" --type bug \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out."
```

`--field NAME=TEXT` is repeatable on both `create` and `edit`; quote multiline
text in the shell. Text is literal, including `@` and any additional `=` signs.
No JSON document is required. The title is separate; `-d` cannot substitute for
named answers. Missing, blank, duplicate and unknown answers are rejected.
An explicitly empty field list needs no answers.

Routine discovery returns only the type and ordered field names, independent of
inheritance depth. Use `trk fields --type bug --verbose --json` for full catalog
provenance and lineage (or `--verbose --format pretty` for readable diagnostics).

Edits replace the complete answer set. To change type, provide the new type and
all its answers in the same command; invalid input leaves the whole issue unchanged:

```sh
trk edit orch-4kq --type bug \
  --field how_to_reproduce="An expired session hangs at login." \
  --field testing_criteria="An expired session returns to login immediately."
```

`trk show` displays answers under their saved filing-time labels, in filing order,
even if the type definition later changes. Existing historical issues retain
their descriptions on reads and unrelated edits; passing a complete `--field`
set explicitly converts one to named answers. Unversioned project configuration
is not supported.

Issue selectors accept a full ID or a unique prefix of either the full ID or its
suffix: `orch-4kq`, `orch-4k`, `4kq`, or `4k` when unique. Ambiguous matches fail;
use more characters. The same rule applies inside `path:ID` references.

## Showing issues in another local project

`trk show path:issue-id` reads an issue from the tracker installed at an explicit
local project path, without switching directories:

```sh
trk show ../api:api-4kq
trk show ../api:4kq                     # unique suffix in that tracker
trk show .:orch-4kq                     # explicitly the current project
trk show orch-4kq ../api:api-4kq         # local and qualified references together
```

Relative paths are based on the current project's **primary Git checkout root**,
not the invocation directory or linked worktree. The same reference therefore
works from the root, a nested directory, and an issue worktree. Outside Git, paths
are relative to the current project root. Absolute paths are also accepted.
`.` explicitly selects the current project, including a subdirectory project.
Paths into linked worktrees use the corresponding project in their primary checkout.

Bare IDs and unique prefixes of full IDs or suffixes refer only to the current tracker.
Qualified paths select exactly that project; trk does not search other repositories or fall
back to an ancestor tracker, and there are no project aliases. Quote the whole
reference when its path contains spaces.

Qualified reads use a temporary database/WAL snapshot under SQLite-compatible
file locks. No files are created or changed in the target, even SQLite's WAL/SHM
coordination files, and its tracker is never installed or upgraded implicitly.
Taking a snapshot briefly blocks writers; an active write or checkpoint can
return `busy` with a retry hint. When no WAL-index exists, acquiring the exclusive
snapshot lock requires opening the database with read/write permission, but
does not write any target bytes.

A missing checkout, missing installation, or unknown issue reports the target
and how to fix the reference or installation. An older target database must be
upgraded explicitly with `trk install` in that project before reading it.

## Difficulty

Difficulty is an optional authored estimate: `small`, `standard`, or `hard`.
It is independent of priority: a P0 can be small and a P3 can be hard. Omitting
it leaves it unset, including for existing issues upgraded from an older database;
trk never infers an estimate or fills in `standard`.

```sh
trk create "Fix a typo" -p P0 --difficulty small \
  --field scope="Correct the help-text typo." \
  --field acceptance_criteria="Help displays the corrected spelling."
trk edit orch-4kq --difficulty hard
trk edit orch-4kq --clear-difficulty
```

`--difficulty` and `--clear-difficulty` cannot be combined on an edit.
Invalid values return `invalid_field` with the allowed values. The interactive
editor includes `difficulty = ""`; an empty value or removing the key clears it.
`trk show` labels absent difficulty as `unset`; issue JSON uses a string or null.
Creation and changes (including clearing) are attributed in `trk log`.
Difficulty does not change priority, ready ordering, authority or a live session.
In schema-2 projects it selects compute at launch: both standard compositions map
small to light, standard to normal and hard to deep. Unset uses normal without
storing an estimate. Project bindings may replace those selections. Preview and
retained launch history distinguish an absent estimate from explicit standard.
Later estimate/config edits affect only later runs.

## Blockers

An issue's incoming blockers are governed by its own `blocker_mode`:

- `all` (the default): every blocker must finish as **done**.
- `any`: one blocker must finish as **done**.

Only an issue in state `closed` with close reason `done` satisfies a blocker.
Closing as `abandoned` never satisfies it. With no blockers, either mode is
unblocked. An issue is ready only when it is open and its blocker mode is satisfied.
Reopening a completed blocker recomputes readiness.

```sh
trk create "Ship after both reviews" --blocked-by orch-a1 --blocked-by orch-b2
trk create "Use either implementation" --blocker-mode any --blocked-by orch-a1 --blocked-by orch-b2
trk edit orch-c3 --blocker-mode all
trk dep add orch-a1 --blocks orch-c3
trk dep remove orch-c3 --blocked-by orch-b2
```

Changing a mode affects only that issue's incoming blockers. Completing one
blocker in `any` mode does not close, abandon or otherwise change its siblings.
One done blocker and one abandoned blocker satisfy `any`, but not `all`; all
abandoned blockers leave either mode blocked. `trk show` explains the mode even
when there are no blockers and labels abandoned edges as not satisfied.

Dashboard `blocks N` counts outgoing blocker edges, not issues guaranteed to become
ready on completion. Other incoming blockers, the target's mode and its state still
govern readiness. JSON retains `derived.unblocks_higher_priority` for outgoing
edges to non-closed higher-priority issues. `derived.progress.closed` is a done
count, excluding abandoned blockers; its historical key is unchanged.

## Epics

Epics are deliberately curated, named groupings for themes; an issue belongs to at most one.
Create one explicitly before assigning it. Names start with a lowercase letter and contain
only lowercase letters, digits and hyphens. Any actor may create an epic.

| Command | Purpose |
| --- | --- |
| `trk epic create <name> [-d DESCRIPTION]` | Create an epic explicitly |
| `trk epic edit <name> -d TEXT` | Replace an existing epic's description; preserve its name, members and archival status |
| `trk epic list [--all]` | Active epics, descriptions and total member issue counts; `--all` includes archived |
| `trk epic rename <old> <new>` | Rename and cascade every existing issue reference |
| `trk epic archive <name>` | Hide from the default listing and reject assignments; retain existing members |
| `trk create TITLE --epic <name>` | Assign an existing active epic at creation |
| `trk edit <ID> --epic <name>` | Assign or change the epic |
| `trk edit <ID> --clear-epic` | Remove the epic |

All commands support `--json`. Epic mutations return an epic object; listing returns an array.
Each epic has `name`, `description`, `created_by`, `created_at`, `archived_at` and `issue_count`.
Counts include member issues in every state, including closed issues.
`-d` (long form `--description`) accepts text, `@file`, or `@-` for stdin.
It is required for `epic edit`; empty text clears the description. An unknown name fails without creating an epic.

Unknown or archived assignments return `invalid_field` with active names in `error.allowed`
and a hint to pick one or omit the epic if none fits. Assignment never creates an epic.
Unrelated edits preserve membership in an archived epic. The interactive editor includes
`epic = ""` in its TOML front matter; an empty value or removing that key clears membership.
`trk show` displays the epic in pretty output and as a string or null in JSON.

`trk log [ID]` shows an issue's timeline when given an ID; without one, it shows the entire
project timeline, including `epic_create`, `epic_rename` and `epic_archive` events with no
issue ID. Epic description edits record a project `set` event with the epic name and description changes.
Assigning or clearing membership records an issue `set` event.

## Tags

Project-approved tag names and instruction text are listed by `trk tag list`.
Assign several with `trk create TITLE --tag NAME --tag OTHER`.
Edit membership with repeatable `trk edit ID --add-tag NAME --remove-tag OTHER`,
or remove every membership with `trk edit ID --clear-tags`. Clear cannot be
combined with add/remove. Assignments are atomic and duplicate-free; unknown
names return `invalid_field` with allowed names in `error.allowed`.

The issue editor round-trips `tags = ["name", "other"]` in TOML front matter;
an empty array or removing the key clears membership. Unrelated edits preserve
tags. Removing a configured definition does not remove existing memberships:
they remain visible and can be retained or removed without restoring the definition.
Create history includes tags; membership changes record a `set` event.
`--dry-run` validates and previews tag changes without saving them.

In the terminal dashboard, `T` opens the tag filter; it narrows the current
text filter and issue scope. Choose **Unset** for issues without tags, or clear
the tag filter to restore that scope. `t` edits the selected issue's tags:
Space toggles a name, `c` clears the draft, Enter saves, and Esc cancels.
Removed definitions remain visible and removable. List chips use spare width;
details show full names and literal instructions. `c` (create) and `e` (edit)
open the issue editor with the allowed tag catalog alongside the tags array.


