### Launcher profiles

`[launcher] use` tries named profiles in order and selects the first available one.
When writing a built-in config, `trk install` probes Herdr's UI, `hc ls` and
`tmux -V`, then keeps available profiles in that order, including tmux automatically.
All three profile definitions remain in the config. An `available` argv must succeed;
without it a non-Herdr profile passes the availability check (the Herdr driver probes
its UI). Selection skips unavailable profiles, not invalid configurations: the first
available non-Herdr profile must have a nonempty `start` argv, otherwise launch fails
with `config_invalid` rather than trying the next profile. If no profile is available,
launch fails before claiming or starting a session; the hint lists profiles tried and
suggests installing a launcher, editing `[launcher] use`, or `trk run --foreground`.
The selected name is recorded on the claim, and attach/focus, send, resume, conditions and
GC keep using that profile even after `use` changes. Keep profiles needed by historical
sessions in the config.

Profiles accept `available`, `start`, `attach`, `send`, `exists`, `focus`,
`close` and `rename` argv arrays. Herdr's driver supplies start; other profiles
require a nonempty `start`. Other operations can be omitted, but their capabilities
are then unavailable: CLI resume and automatic wake delivery require a nonempty
`send` on the claim's pinned profile, never another profile from `use`.
Missing attach, send, close and rename commands are skipped where optional;
see [session liveness](sessions.md) for `exists` and driver behavior.
Entries remain separate arguments, with substitutions `{name}` (session address), `{cwd}`,
`{shell_command}` (launch command including directory and environment), `{text}`
and `{title}`. By default (`start_output = "line"`), start's first stdout line
replaces the generated session name; empty stdout retains it. With
`start_output = "json"`, stdout must be a JSON object with a nonempty string
`address`; an invalid response retains the claim and reports an error to avoid
launching a duplicate session. Inspect the claim and launcher before retrying;
see [failed-launch recovery](issues.md#quick-start). Stderr is diagnostics, never
a session address.
The hc seed uses `hc run --json --bg` and `start_output = "json"` to bind the
terminal object's address. Existing configs are preserved on install: add
`start_output = "json"` under `[launcher.hc]` and `--json` to its `hc run` argv
when upgrading; custom profiles keep their existing contract unless opted in.
The tmux seed requests a stable session ID so rename does not break later operations.
Retry settings on `[launcher]` apply to profiles unless overridden there.

Each profile can set `name = "trk-{id}"`, `name_max = 32` and
`name_chars = "a-z0-9_-"` (the defaults). Templates accept `{id}` (full issue ID),
`{prefix}`, `{project}` (project-root directory name), `{agent}` and `{type}`.
Use, for example, `name = "{project}-{id}"` to distinguish projects sharing a prefix.
Names are ASCII-lowercased, characters outside `name_chars` become `-`, and the
result is limited to `name_max` characters. Character sets accept inclusive ranges
and literal characters; a trailing `-` is literal. Changing naming rules does not
rename existing sessions: later operations use the address recorded on the claim.

`driver = "herdr"` supplies Herdr's start, exists, focus, close and rename defaults;
the seed's attach and send still use `hc`. Worktree-backed runs open a new space
named with the issue title and rooted in the launch directory. Runs without a
worktree open named issue tabs in the local space whose effective project is the
same tracker root in the primary checkout, regardless of focus or display name.
Like the dashboard, this uses the first live terminal cwd in tab order, resolved
to the nearest tracker within that checkout; separate nested trackers in one Git
repository remain separate projects. Non-Git folders must have their own tracker.
The creation folder is used only when no live terminal cwd is available.
Dashboard launches prefer their exact space ID only when its effective project
and machine match. With no matching space, the first launch creates the project
space with the issue as its first named tab; later launches reuse it. Multiple
matching spaces require launching from the intended project's dashboard rather
than guessing. Shared placement verifies the returned terminal in the expected
tab and space, not the space's creation folder.
JSON includes the actual terminal address and `placement` (`visible` or `failed`).
Observation timeout warns without ending the session. An uncertain creation
response retains the claim and never starts a duplicate session. When Herdr is
unavailable, selection tries the next profile in `[launcher] use`.

#### Opt-in local Rex

Explicit Rex profiles support direct native OMP launches. The separate pi-host
path retains its provider qualification restrictions; see the runtime boundaries
below.

Rex is not selected or installed by default. To opt manual runs and worker dispatch
into Rex, choose a profile with `driver = "rex"` and an explicit local Unix endpoint:

```toml
[launcher]
use = ["local-rex"]

[launcher.profiles.local-rex]
driver = "rex"
server = "unix:///absolute/path/to/rex/server.sock"
```

Legacy configs use `[launcher.local-rex]` instead of `[launcher.profiles.local-rex]`.
Copy the endpoint from `rex whoami --json`; keep percent-encoding in the URI.
Rex must already be running and support API revision 31 or later, window
idempotency keys, background focus, and terminal command/cwd/environment options.
A missing CLI, unavailable endpoint or unsupported capability is an actionable
failure, never permission to launch on another server or fall through to another
profile. `--dry-run` performs no Rex calls and creates no claims, bindings or files.

One durable project binding selects the session by full ID, not its label. Runs
open background windows in that session, passing argv directly. Both launch
preflight and the run-bound bootstrap validate the working directory, including
nested projects and workflows without a worktree. Rex's fallback to a home
directory is never accepted.

The run ID is the creation idempotency key. Rex's replay cache is short-lived;
trk does not retry an uncertain creation request. Before starting the harness,
the bootstrap atomically registers its actual `REX_BLOCK`. A second bootstrap
for the same run is refused even in the same block after a restart.

Inspect `trk show ID --with runs,claims --json` for the pinned endpoint, server
identity, session, window and registered block. A lost reply can recover from
registration. Otherwise the claim and worker capacity remain reserved, including
after lease expiry, with diagnostics. A crash after registration but before
starting the harness is also uncertain; absence of harness output is not proof
that retrying is safe. Confirmed failures before creation release the reservation.
Never release an uncertain run until its recorded resources are reconciled and
no delayed bootstrap can start. A pending project-session creation likewise
requires reconciliation rather than creating a second session by title.

Select `std.harnesses.omp` (schema 2) or `omp` (legacy) for direct native OMP.
The compiled command preserves configured model, reasoning, environment,
instruction files and briefing arguments; trk does not substitute pi-host.
Later `send`, condition wakes and human resume type marked text and Enter into
the pinned Rex endpoint and registered block. Success means launcher delivery
only, not harness acknowledgement or completion. Direct OMP has no pi-host
mutation fencing, live-instance grants or inbox receipts.

The separately selected `std.harnesses.pi-host` / `pi-host` adapter uses a durable
inbox, never terminal `send`, and remains subject to its qualification restrictions.
Native pi and arbitrary wrappers are not supported for fresh managed Rex launches.
See [runtime setup and mutation boundaries](sessions.md#rex-pi-host-boundary).
Legacy tmux, hc and Herdr behavior is unchanged. Existing sessions retain their
recorded launcher, endpoint, block and delivery path; changing configuration
does not migrate them.

Rex reap and manual/queued GC re-attest the recorded local server and resolve only
the run's full owned block ID, even after its tab moves or is renamed. GC closes
only that block, preserving user splits, other runs and the project session.
Missing identities, unreachable or changed servers and ambiguous replies remain
unknown, never proof of absence. Dry-run probes but does not close resources.
Pending launches retain their claims and worker reservations. Unconfigured
lifecycle operations remain unavailable.

