# Issues and CLI

Use this chapter to track and inspect issues from a terminal. For initial
setup and a first issue in the browser, see [Get started](introduction.md).
The CLI and dashboard share one issue graph in `trk.db` under `~/.trk` (or
`TRK_HOME`). Changing directories never switches databases. See
[Design and state machine](design.md) for the model.

An issue has a title, named text answers (or a legacy description), a required
type, a priority, an optional difficulty, notes, tags, an optional epic, at most
one repository, a blocker mode (`all` by default) and one of four states:

```
open → claimed → closed
               → open               release, reap or lease expiry
               → waiting → closed   completion gate passed with evidence, or a human closed it
                         → claimed  gate wake, human CLI resume or eligible same-session chat resume
                         → open     continuation unavailable, delivery failed or a human reopened it
closed → open                       reopen
```

A turn ends by closing the issue, releasing it back to **open** for another session,
or leaving it **waiting** for a merge, review, decision or other prerequisite.
Waiting ends the claim, not necessarily the session. Choose a manual wait for
a human decision or an eligible named gate. One installation-wide queue runs
compatible due gates concurrently in each wait's accepted context; manual waits never
execute. See [waiting and queue](waiting-and-queue.md).

The standard `local` and `github` compositions select `change` with a repository
and `research` without one. Override these with `[issues] default_type` and
`default_type_without_repository`. Research requires an actual question and scope;
never invent answers or silently turn a requested change into research. A custom configuration with
no effective default requires an explicit `--type`; importing standard alone
does not establish a global catalog default.

## Quick start

After [installing the executable](install-upgrade.md), initialize a fresh
tracker once. This human walkthrough needs neither Git nor an agent launcher.
If you have old project databases, use the [offline import procedure](install-upgrade.md#planning-an-offline-import)
instead of pointing `TRK_HOME` at them. `trk install` does not import them.

```sh
trk install
trk whoami --compact --json
```

Check `data.home` and `data.actor`. If the actor is null, set `email` under
`[user]` in the tracker home's `config.toml` to your own email before writing.
Agents use their own agent identity, not the configured human fallback.

Start with independent research. In a standard installation, omitting `--repo`
selects `research` even inside Git:

```sh
trk create "Check the filing form" -p P1 \
  --field question="What do I need to file independent research?" \
  --field scope="Inspect the default fields in this installation."
trk list 'repo=none'
trk ready
```

Replace `04kq7` below with the **whole ID** printed by `create`, including any
leading zeroes. Claim the issue, inspect the form, then record what you found
and close it. The note below assumes the standard fields.

```sh
trk claim 04kq7
trk fields
trk note 04kq7 "The research form requires question and scope, in that order."
trk close 04kq7 -m "Checked the default form with trk fields."
trk log 04kq7
```

For a change, select a Git checkout you trust. From inside it, `--repo .`
uses the primary checkout's optional `.trk/config.toml` automatically, with
no registration. These examples assume the standard `change` contract.
Replace `8md2x` with the ID of the first change:

```sh
trk fields --repo . --type change
trk create "Add claim leases" --repo . --type change -p P1 \
  --field scope="Expire crashed agents' claims." \
  --field acceptance_criteria="Expired claims become available; live claims stay owned."
trk create "Enable leases in production" --repo . --type change --blocked-by 8md2x \
  --field scope="Enable claim leases in production." \
  --field acceptance_criteria="Production uses the verified lease policy."
trk ready --repo .         # the second change must wait for the first
trk show 8md2x             # works from any directory
trk list                   # includes the research and both changes
```

Managed agents are optional. A standard independent research run uses private
session scratch space; a change runs in an isolated worktree of its saved
checkout. Inspect the latter with `trk run 8md2x --dry-run --full --json`.
For prerequisites and the path through local landing, see
[your first managed run](first-managed-run.md).

Add `--run` to a valid `trk create` command to create an issue and
immediately launch its agent, equivalent to `trk run <new-ID>` with default routing
and launcher settings. The receipt reports whether the session started;
`--full` shows launch details. JSON still returns the run result (`data.issue`
is the new ID).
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

Issue mutations print an outcome receipt on a terminal or with `--format pretty`, for example
`Closed #04kq7 — Add claim leases (done).` This applies to `create`, `edit`,
`claim`, `renew`, `release`, `wait`, `resume`, `close`, `reopen`, `note`,
`link`, `unlink`, `dep add` and `dep remove`. Add `--full` for issue details.
`--dry-run` on `create`, `edit`, `wait` or `close` describes a proposed change,
not a saved one. A resume receipt reports the session outcome, not an agent's
acknowledgement. Redirected output still defaults to JSON; `--full` does not
change the structured response.

For structured results, pass `--json` (or `--format pretty|json|jsonl` to choose
a format). The [JSON API](json.md) uses `schema_version: 14`; command errors
include a stable `code`, an optional `hint`, and exit codes 1–5. Parser errors,
help, SVG graphs, raw queue logs and watch progress are not JSON envelopes.

`trk show ID` is concise by default in both pretty and JSON output. Use
`trk show ID --verbose --json` for detailed content origins, routing provenance
and frozen launch plans. Ordinary routing decisions remain in the default view;
`--with events` still returns the unchanged event timeline.
`--with` defaults to `deps,notes`; `--with runs` selects durable run and claim
history, as do `--with claims` and `--with all`. Use `--with notes,runs` for
notes alongside both histories. `trk runs ID` also reports runtime status.

Pretty output colors priorities consistently (P0 red, P1 yellow, P2 cyan, P3 dim) and states
(open green, claimed yellow, waiting cyan, closed dim green). Full issue details (`trk show` and
other commands displaying an issue) use bold cyan IDs and section headings, green ready indicators,
and yellow blocked and condition-due indicators. Metadata, timestamps, and field labels
are dimmed; description and note bodies retain their existing rendering. Labels and state glyphs
remain present without color. ANSI styling is enabled only for pretty output on a terminal;
`NO_COLOR` or `--no-color` disables it, and piped output is unstyled. JSON and JSONL output never
contain ANSI styling.

## Selecting and moving checkouts

New issues start without a repository, even in a Git checkout or an agent
session. The editor, `create --run` and follow-ups use the same rule. Neither
an epic nor a dependency selects a checkout. `trk fields --type TYPE --json`
shows the type's `repository` policy even when you cannot file it here:
`required` needs `--repo .` or `--repo PATH`, `optional` accepts either context,
and `forbidden` needs the selector omitted. Use the same selector for discovery
and creation to get the right defaults and answer names.

Use `trk create --repo PATH` to associate an issue with a checkout. No
registration, initialization or approval step is needed. Relative paths start
where you invoke trk. You can select a subdirectory, a symlink or a linked
worktree; trk records the primary checkout. Nested Git repositories, submodules and separate
clones have distinct IDs, even if their names or origin URLs match. Missing paths,
files, non-Git directories and bare repositories cannot be associated.

**Select only checkouts you trust.** For filing, discovery and later runs,
trk automatically trusts the primary checkout's `.trk/config.toml`, tracked
or ignored. It can supply executable verification, launcher and gate commands.
Discovery and previews do not run those commands. If the file is absent,
the user catalog applies. If it is invalid, operations needing that catalog
fail rather than silently falling back. Unassociated work ignores it.

`show`, `claim`, `run`, `wait`, `resume` and `close` take the issue ID, not a
repository override. A follow-up is a new issue: pass `--repo PATH` again
if it belongs to a checkout. `--worktree` on a claim does not attach one.

In a terminal, omit the title to open `$VISUAL` or `$EDITOR`:

```sh
trk create                         # No repository, even inside a checkout
trk create --repo .                # explicitly choose this checkout
trk create --repo ~/src/api        # choose another checkout
trk edit 8md2x                     # use this issue's saved association
```

The editor shows **No repository** or a label and the full primary path. Check
the path when two checkouts have the same name. This is a read-only comment,
not a TOML setting. To change the destination, cancel by emptying the file
and start again with the intended selector. For an existing issue, use the
move commands below. A dashboard filter does not select a checkout for creation.

The initial type and answer sections match `trk fields` with the same `--repo`
and `--type` options. Any supplied `--field` values are filled in by name.
On edit, the form starts with the saved answers. Changing the type does not
switch repositories. If validation fails, the editor reopens with the error
and your draft; remove any answers the new type no longer accepts.

`trk fields --repo PATH` discovers filing fields without adding to the inventory.
`trk list` and `trk ready` show matching work across the installation.
`--repo PATH` filters those rows to one checkout, while `repo=none` selects
unassociated work. Neither changes how cross-repository blockers are evaluated.
An unused checkout returns an empty list. Previews and failed filing attempts
do not add inventory records.

`trk whoami --compact --json` reports the tracker directory as `data.home`. It reports
`data.repository: null` unless you pass `--repo PATH`, even inside Git. An
explicitly selected but unrecorded checkout has a repository object with a
null `id`; inspecting it does not associate an issue.

`trk repo list` shows recorded checkouts by their full paths, including checkouts
that are missing. Global issue reads, history and dependency operations still
work when a checkout is missing. A bound launch refuses to substitute the caller's
checkout.

`trk edit ID` preserves the association unless you pass `--repo PATH` to
attach or switch checkouts, or `--clear-repo` to detach. Only open, unclaimed
issues without active checks, live sessions or retained checkout resources can
move. The destination catalog must accept the type and answers. If the type
or required fields change, supply the complete target answers in the same edit:

```sh
trk fields --type research
trk edit 8md2x --clear-repo --type research -t "Choose a lease duration" \
  --field question="Which lease duration fits?" --field scope="Compare observed claim lifetimes."
trk edit 8md2x --repo ../api               # keep compatible research answers
```

Use `--dry-run` to preview without saving. A failed edit changes nothing.
The issue keeps its ID, notes and run history. `trk log ID` records the move;
unchanged answers keep their original labels, order and provenance. You can
still read or retitle the issue if its type is later removed.

A manual claim records the current worktree only if it belongs to the issue's
stored checkout. Use `--worktree PATH` to provide an explicit location. Read
commands leave claims alone. Ordinary writes process expired leases across the
installation using the stored deadlines, regardless of the invoking checkout.

After physically moving a checkout, use `trk repo move OLD_PATH NEW_PATH`. Use the
recorded primary path for `OLD_PATH`, which must no longer exist. The original
Git common directory must retain its physical identity: copying, recloning or
moving across filesystems is not a relocation. A conflicting recorded path,
live claim or run, or executable wait blocks the move. A successful move keeps
the repository and issue IDs and leaves historical runs and accepted waits
unchanged. This command updates tracker bookkeeping, not the Git worktrees.

## Required text fields

Each field of the selected type requires a nonblank answer.
Discover fields without creating an issue; omit `--type` to inspect the selected default:

```sh
trk fields --repo . --type bug
trk fields --json                          # default without a repository
trk create "Fix login timeout" --repo . --type bug \
  --field how_to_reproduce="Log in after the session expires; the request times out." \
  --field testing_criteria="Expired sessions return to login without timing out."
```

`--field NAME=TEXT` is repeatable on both `create` and `edit`; quote multiline
text in the shell. Text is literal, including `@` and any additional `=` signs.
No JSON document is required. The title is separate; `-d` cannot substitute for
named answers. Missing, blank, duplicate and unknown answers are rejected.
An explicitly empty field list needs no answers.

Routine discovery returns the type, repository policy and ordered field names,
independent of inheritance depth. Use `trk fields --repo . --type bug --verbose --json` for full catalog
provenance and lineage (or `--verbose --format pretty` for readable diagnostics).

Supplying `--field` on edit replaces the complete answer set. To change type,
provide the new type and all its answers in the same command. For example,
to reclassify an issue already associated with a checkout as a standard bug:

```sh
trk edit 9xaj2 --type bug \
  --field how_to_reproduce="An expired session hangs at login." \
  --field testing_criteria="An expired session returns to login immediately."
```

`trk show` displays answers under their saved filing-time labels, in filing order,
even if the type definition later changes. Existing historical issues retain
their descriptions on reads and unrelated edits; passing a complete `--field`
set explicitly converts one to named answers. Invalid input leaves the whole
issue unchanged. Both user and repository configuration require `schema = 2`.

## Issue IDs

New repository issues have IDs such as `trk-4km2x`, `maa-8pq3z`, or `bs-7nw2k`.
Independent issues (filed without `--repo`) have bare IDs such as `04kq7`, even
inside Git. The random part starts at five lowercase base32 characters and can
grow on repeated collisions. Keep leading zeroes, even in an all-digit ID.

The default prefix comes from the primary checkout's folder, even when filing
from a subdirectory or linked worktree. Split the name at punctuation, whitespace
and other non-ASCII-alphanumeric characters, at a lowercase letter or digit
followed by uppercase, and between an acronym and a capitalized word
(`HTTPServer` → `hs`). Lowercase a single word or use the initials of multiple
words, then keep at most 12 characters. A name with no ASCII letters or digits
uses `repo`. For example, `my-awesome-app` gives `maa` and `BackendService` gives `bs`.

Override the slug for future issues in the primary checkout's `.trk/config.toml`:

```toml
schema = 2

[issues]
prefix = "api"
```

Use 1–12 ASCII lowercase letters or digits, with no spaces or hyphens. Prefixes
can be shared and do not identify the repository; use the stored association.
Renaming or moving a checkout, changing its config, or reassigning or detaching
an issue never changes an existing ID.

Supply the full, case-sensitive ID without `#`: `api-04kq7` is neither `04kq7`
nor `api-04KQ7`. `trk/api-04kq7` is a branch name, not an issue ID.
`trk show ID` looks up only the supplied string, without consulting import
mappings. Offline import assigns fresh IDs; use the recorded mapping, not
the suffix of an old ID.

For dynamic shell completions, run `eval "$(COMPLETE=bash trk)"` in Bash,
`eval "$(COMPLETE=zsh trk)"` in Zsh, or `COMPLETE=fish trk | source` in Fish.
Source completions again after upgrading. Issue completions use exact IDs from
the selected installation, not historical mappings.

## Historical issue references

`trk show path:ID` no longer opens another tracker. It returns `bad_args` and
points to `trk import lookup OLD_ID --source TOKEN`. For example, substitute
the token shown for the source in your activated import's `plan.json`:

```sh
trk import lookup app-4kq --source src-0123456789abcdef01234567 --json
```

Lookup reads the immutable import ledger of the selected installation, not the
source database. Use the exact opaque token from the [import report](install-upgrade.md#planning-an-offline-import),
not a filesystem path or checkout basename. Proposed keys in `mappings.json`
are not live aliases. Lookup succeeds without `--source` only when exactly one
mapping matches. The JSON result is `{source, old_id, id}`, all strings. Multiple
matches return `ambiguous_reference` (exit 2) with an `error.candidates` array of
the same objects; no match returns `not_found` (exit 3) with no fallback. Use
the returned `id` with `trk show`.

## Mentions in issue text

A canonical prose mention uses a standalone `#ID`, for example `See #api-04kq7.`
or `See #04kq7.` The random part must contain at least five characters from
`0123456789abcdefghjkmnpqrstvwxyz`, optionally preceded by a valid prefix and a hyphen.
Bare words, tokens embedded in other words and URL fragments are not mentions.
A mention resolves only if the full ID exists in the local database.
CLI arguments and JSON IDs omit the `#`.

Use `trk show ID --mentions --json` to inspect [mention metadata](json.md#prose-mention-metadata).
This reports locations and whether each candidate resolves. In the dashboard,
follow a mention from the issue details and return to the original issue.

Historical `path:ID` text stays as written. Navigation uses recorded import
mappings, never the current directory. If the reference is unknown or
ambiguous, opening it explains why rather than choosing a different issue.

Resolution is read-only: it preserves the original text and URLs, creates no
backlinks or blocker edges, and does not change readiness or `trk link` behavior.

## Difficulty

Difficulty is an optional authored estimate: `small`, `standard`, or `hard`.
It is independent of priority: a P0 can be small and a P3 can be hard. Omitting
it leaves it unset, including for existing issues upgraded from an older database;
trk never infers an estimate or fills in `standard`.

```sh
trk create "Fix a typo" --repo . -p P0 --difficulty small \
  --field scope="Correct the help-text typo." \
  --field acceptance_criteria="Help displays the corrected spelling."
trk edit 04kq7 --difficulty hard
trk edit 04kq7 --clear-difficulty
```

`--difficulty` and `--clear-difficulty` cannot be combined on an edit.
Invalid values return `invalid_field` with the allowed values. The interactive
editor includes `difficulty = ""`; an empty value or removing the key clears it.
`trk show` labels absent difficulty as `unset`; issue JSON uses a string or null.
Creation and changes (including clearing) are attributed in `trk log`.
Difficulty does not change priority, ready ordering, authority or a live session.
At launch, both standard compositions map small to light, standard to normal
and hard to deep. Unset uses normal without storing an estimate. The effective
catalog can override those selections. Previews and retained launch history
distinguish an absent estimate from explicit standard.
Later estimate/config edits affect only later runs.

## Blockers

Use exact IDs from this installation for `--blocked-by`, `--blocks` and
`trk dep add` / `trk dep remove`. Either endpoint can be unassociated or in
another checkout. Adding an edge that creates a cycle rejects the entire write,
including a new issue and its other edges. No `path:ID` lookup or remote
tracker access is involved. Losing a checkout does not complete its issues or
remove their edges. An offline import must resolve both ends through their
source mappings; an unknown reference blocks import, not just one search result.

An issue's incoming blockers are governed by its own `blocker_mode`:

- `all` (the default): every blocker must finish as **done**.
- `any`: one blocker must finish as **done**.

Only an issue in state `closed` with close reason `done` satisfies a blocker.
Closing as `abandoned` never satisfies it. With no blockers, either mode is
unblocked. An issue is ready only when it is open and its blocker mode is satisfied.
Reopening a completed blocker recomputes readiness.

```sh
trk create "Ship after both reviews" --repo ../api --blocked-by a16v4 --blocked-by b2x89 \
  --field scope="Publish the API." --field acceptance_criteria="Clients can query the new endpoint."
trk create "Compare implementations" --blocker-mode any --blocked-by a16v4 --blocked-by b2x89 \
  --field question="Which approach is faster?" --field scope="Test the first completed implementation."
trk edit c3p8z --blocker-mode all
trk dep add a16v4 --blocks c3p8z
trk dep remove c3p8z --blocked-by b2x89
```

Changing a mode affects only that issue's incoming blockers. Completing one
blocker in `any` mode does not close, abandon or otherwise change its siblings.
One done blocker and one abandoned blocker satisfy `any`, but not `all`; all
abandoned blockers leave either mode blocked. `trk show` explains the mode even
when there are no blockers and labels abandoned edges as not satisfied.

Dashboard `blocks N` counts outgoing edges to nonclosed issues, not issues
guaranteed to become ready on completion. Other incoming blockers, the target's
mode and its state still govern readiness. JSON retains `derived.unblocks_higher_priority` for outgoing
edges to non-closed higher-priority issues. `derived.progress.closed` is a done
count, excluding abandoned blockers; its historical key is unchanged.

For a short, read-only check, `trk observe 8md2x --timeout 30s` waits for that
exact issue to close as done. It adds no edge, creates no durable wait and
does not release a claim. `--observer ID` identifies the observing issue
(inferred for a managed run); observing itself or a dependent is rejected.
An abandoned target or timeout is not success. See [JSON results](json.md).

## Epics

Epics are installation-wide, curated groups. One epic can span several checkouts
and unassociated work. An issue belongs to at most one epic.
Create one explicitly before assigning it. Names start with a lowercase letter and contain
only lowercase letters, digits and hyphens. Any actor may create an epic;
agents should do so only on explicit human request.

| Command | Purpose |
| --- | --- |
| `trk epic create <name> [-d DESCRIPTION]` | Create an epic explicitly |
| `trk epic edit <name> -d TEXT` | Replace an existing epic's description; preserve its name, members and archival status |
| `trk epic list [--all] [--repo PATH] [QUERY]` | Active epics and member counts; `--all` includes archived epics |
| `trk epic rename <old> <new>` | Rename and cascade every existing issue reference |
| `trk epic archive <name>` | Hide from the default listing and reject assignments; retain existing members |
| `--epic <name>` on `trk create` | Assign an existing active epic alongside the type's required answers |
| `trk edit <ID> --epic <name>` | Assign or change the epic |
| `trk edit <ID> --clear-epic` | Remove the epic |

All commands support `--json`. Epic mutations return an epic object; listing returns an array.
Each epic has `name`, `description`, `created_by`, `created_at`, `archived_at` and `issue_count`.
Counts include member issues in every state, including closed issues.
Without a filter the catalog includes empty epics. With a checkout, query or
saved view, only epics with matching members appear, and only those members
count. For example, `trk epic list --repo ../api` counts API work and
`trk epic list --all repo=none` counts unassociated work, including members
of archived epics. Filtering never changes membership or archival status.
`-d` (long form `--description`) accepts text, `@file`, or `@-` for stdin.
It is required for `epic edit`; empty text clears the description. An unknown name fails without creating an epic.

Unknown or archived assignments return `invalid_field` with active names in `error.allowed`
and a hint to pick one or omit the epic if none fits. Assignment never creates an epic.
Unrelated edits preserve membership in an archived epic. The interactive editor includes
`epic = ""` in its TOML front matter; an empty value or removing that key clears membership.
`trk show` displays the epic in pretty output and as a string or null in JSON.

`trk log [ID]` shows an issue's timeline when given an ID; without one, it shows the entire
installation timeline, including `epic_create`, `epic_rename` and `epic_archive` events with no
issue ID. Epic description edits record a `set` event with the epic name and description changes.
Assigning or clearing membership records an issue `set` event.

## Tags

`trk tag list` shows the user catalog's tag names and instruction text. Creation
and additions validate names in the selected issue context; a checkout with
its own manifest supplies its own tag definitions. Add `--tag NAME --tag OTHER`
to a complete `trk create` command to assign several.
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

In the browser, `T` focuses the tag filter. Combine it with text, repository
and epic filters. Choose **Untagged** for issues without tags, or **All tags**
to clear it. **Edit issue** changes assignments. Filtering uses recorded names,
including assignments whose definitions are no longer configured.


