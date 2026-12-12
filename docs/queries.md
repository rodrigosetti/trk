# Queries and saved views

`trk list QUERY` and `trk ready QUERY` query the current project's database, not
other projects. `ready` adds the readiness filter to the same query language.
Quote the query so your shell does not interpret operators, spaces, or globs.

```sh
trk list 'state!=closed'
trk ready 'priority<=P1'
trk list 'state in (open,claimed) type=change'
trk list 'epic=auth-rework'
trk ready 'epic=""'
trk list 'tag=backend tag=security'
trk ready 'tag in (backend,frontend) priority<=P1'
trk list 'claimed-by=me'
trk list 'claimed-by=agent:*'
trk list 'blocks=orch-m1 state!=closed'
trk list 'closed>-7d reason=done'
trk list 'text~"feature flag"'
```

## Syntax

Terms are joined by implicit AND. Prefix a term with `NOT ` or `!` to negate it.
Use `name in (a,b,c)` to match any listed value for one field; there is no general
OR operator or grouping syntax.

```text
name=value  name!=value  name<value  name<=value  name>value  name>=value
name~value
name in (a,b,c)
NOT term  !term
ready  blocked  due  stale-lease
```

| Field | Meaning |
| --- | --- |
| `id`, `title`, `state`, `priority`, `type`, `reason` | Issue ID, authored fields, state, or close reason (`done`, `abandoned`) |
| `epic` | Curated epic name (including archived epics); `epic=""` matches unassigned issues, `epic!=""` matches assigned issues |
| `tag` | Exact stored tag membership, including names whose definitions were removed; `tag=""` matches untagged issues, `tag!=""` matches tagged issues |
| `claimed-by`, `created-by` | Claimant or creator actor |
| `created`, `updated`, `closed`, `next-run` | Timestamps |
| `text` | Full-text search over titles, descriptions, and notes |
| `blocks`, `blocked-by` | Issues on either side of a blocker relationship |

| Flag | Matches |
| --- | --- |
| `ready` | Open issues whose blocker mode is satisfied: every blocker done for `all`, one done for `any`, or no blockers in either mode |
| `blocked` | Nonclosed issues whose blocker mode is not satisfied |
| `due` | Waiting issues with a named gate eligible to run now; manual waits are never due |
| `stale-lease` | Claims whose lease has expired; reading does not process lease expiry |

A blocker counts only when its state is `closed` and its close reason is `done`.
An abandoned blocker never counts. The mode defaults to `all`; select it with
`trk create --blocker-mode all|any` or change it with `trk edit ID --blocker-mode all|any`.
Reopening a done blocker recomputes these flags. See [blockers](issues.md#blockers)
for examples.

Values can be words or quoted strings. Unquoted `me` resolves to the acting actor.
Times accept `now`, relative durations such as `-7d`, `-12h`, and `+30m`, dates
such as `2026-11-01` (midnight UTC), or RFC 3339 timestamps.

For ordinary text fields, `=` and `!=` accept SQLite globs (`*`, `?`, `[...]`).
With `~`, a value containing `*`, `?`, or `[` uses a glob; otherwise it uses
SQLite `LIKE` with `%` added at both ends. In this nonglob form, `%` matches
zero or more characters and `_` matches one character; they are not escaped,
even inside quoted values. For example, `title~"release_1%"` also matches
`release-12`. For `text`, use `text~"feature flag"` for a full-text phrase.
Blocker fields resolve full issue IDs or unique prefixes of either full IDs or
suffixes, rather than matching arbitrary strings.

Tag predicates support `=`, `!=`, and `in`, matching literal stored names, not
descriptions, substrings, globs, or the actor alias `me`. `tag=a tag=b` requires
both tags; `tag in (a,b)` requires either. `tag!=a` and `NOT tag=a` both include
untagged issues. Each issue appears once even when several tags match, and limits
count distinct issues. Other tag comparison operators are rejected.

## Output and ordering

Both commands default to priority, then oldest creation time, then ID.
`--sort` accepts comma-separated keys; prefix a key with `-` for descending order.
Keys are `id`, `state`, `title`, `priority`, `type`, `epic`, `created`, `updated`,
`closed`, `claimed-by`, `lease`, and `next-run`. Issues without an epic sort last
for both `epic` and `-epic`. ID breaks remaining ties.

```sh
trk list 'state=waiting' --sort next-run
trk list 'state!=closed' --sort priority,-updated --limit 20
trk list --sort epic,priority --fields id,epic,title --json
trk ready --fields id,priority,type,title --json
```

`--fields` chooses pretty-table columns or JSON object keys. `--limit` caps the
number of issues. See [JSON API and errors](json.md) for output formats.

## Saved views

Define named views in project or user `config.toml`:

```toml
[views.mine]
query = "claimed-by=me"

[views.waiting]
query = "state=waiting"
fields = ["id", "priority", "waiting", "next-run", "title"]
sort = "next-run"

[views.backend]
query = "tag=backend type=bug"
sort = "priority,created"
```

Run `trk list @mine` or `trk list '@waiting priority<=P1'`. Extra terms narrow the
view; explicit `--fields`, `--sort`, and `--limit` override its defaults. Settings
follow the normal [configuration layers](configuration.md).

`trk run --query 'type=bug priority<=P1'` starts one session for the first matching
ready issue. Add `--limit 3` to start up to three distinct ready sessions once.
`trk run --query '@backend priority<=P1' --limit 3` uses the saved view's filters
and ordering, always adding readiness; the view's limit is also an upper bound.
For example, `trk ready '@backend epic=api priority<=P1'` and
`trk run --query '@backend tag=security' --dry-run` combine saved tag filters
with inline predicates without changing readiness or the default ready ordering.
Preview the ordered batch with `--dry-run`; invalid queries and empty results never
fall back to unfiltered work. See [agent sessions](sessions.md) for independent
claims and partial-failure outcomes.

## Dependency graphs

`trk graph` is a read-only SVG renderer backed by Graphviz `dot`. Install
Graphviz with `brew install graphviz` (macOS) or `apt install graphviz`
(Debian/Ubuntu); `dot` must be on `PATH`.

Choose exactly one selection: an issue ID (full or unique prefix) or `--query`
with the same query/saved-view semantics as `trk list`.

```sh
trk graph orch-m1 -o release.svg
trk graph orch-m1 --depth 3 -o prerequisites.svg
trk graph orch-m1 --depth 0
trk graph orch-m1 --dependents --depth 2 -o impact.svg
trk graph --query 'epic=release' -o release.svg
trk graph --query '@backend state!=closed' --depth 1 -o backend.svg
```

An ID defaults to depth 1 (direct prerequisites); a query defaults to depth 0
(every match, including isolated issues, and every declared edge among matches).
Saved-view limits apply to seeds, just as in `list`. `--depth N` follows up to N
hops beyond seeds; 0 never expands. `--dependents` expands downstream without
reversing arrows. Shared prerequisites appear only once.

Arrows always run left to right, prerequisite → dependent. Solid links currently
block the dependent; dashed links do not hold up work, including unfinished
alternatives to a satisfied ANY join. Each card separates lifecycle state from
readiness and shows ALL/ANY done counts when it has prerequisites. Only closed
as done counts, not abandoned. Cropped cards report prerequisites outside the
view; readiness and progress always describe the full tracker, not the crop.

Without `-o`, stdout is raw SVG, even with global `--json` or `TRK_FORMAT`.
With `-o PATH`, the file is replaced atomically only after a successful render;
stdout is empty. Diagnostics go to stderr. Missing `dot` exits nonzero with an
install hint, no image bytes and no replaced output file. No viewer is launched.

Agents can run `trk graph ID -o release.svg` and embed the file directly with
`<img src="release.svg" alt="Release dependencies">`; no DOT authoring, shell
pipeline or separate rendering step is required.
