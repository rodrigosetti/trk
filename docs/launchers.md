### Launcher profiles

For each issue, `trk run` resolves `[launcher] use` from `TRK_HOME/config.toml`
(default `~/.trk/config.toml`) and, for associated work, the primary checkout's
optional `.trk/config.toml`. Selecting a repository when filing with `--repo PATH`
trusts that checkout's configuration without registration or a prompt. A checkout
can change the order or replace a same-named profile **in full**, including
which operations are absent. Review executable settings before selecting a
checkout. The caller's directory does not choose a profile. Independent work
uses the user manifest even inside Git.

Inspect candidates and their sources with `trk run 04kq7 --dry-run --full --json`
(substitute the exact issue ID). Availability is unresolved and no launcher
commands run. A real background launch selects a profile in configured order
before claiming the issue. Rex server and placement checks follow reservation,
before creating a window.

Fresh automated built-in installs prefer a qualified, already-running local Rex
when the detected default harness is native OMP, Claude, Codex or Pi. Discovery
does not install or start Rex: it ignores contextual Rex pane/server variables,
discovers the local
default, re-attests its explicit Unix endpoint, and checks the required API,
creation and lifecycle capabilities. It writes a named `rex` profile with that
endpoint. Authentication, trust and harness readiness are not installation probes.

Herdr's UI, `hc ls` and `tmux -V` are also probed, retaining usable profiles in that
order after Rex. All three legacy definitions remain available for new runs;
custom argv profiles remain supported too. Rex is a preference, not a requirement
of either standard composition. Ordinary reinstallation preserves the existing
user configuration and profile order. Guided agent setup offers a choice;
guided tracking-only setup does not probe launchers.

Selection skips unavailable legacy profiles, not invalid configurations. The
first available non-driver profile must have a nonempty `start` argv or launch
fails with `config_invalid`. Rex is different: selecting its pinned endpoint is
binding, so a failed Rex probe never falls through to another profile or server.
No usable profile produces an actionable error without stranding a claim.

To start new CLI, batch, worker or dashboard runs on tmux or hc even when Rex is
installed, keep that profile definition and set:

```toml
[launcher]
use = ["tmux"] # or ["hc"]; this is a choice, not a fallback for an existing run
```

Each new managed terminal launch records the profile name, defining scope,
a fingerprint of control operations and, once confirmed, the terminal address.
Custom launcher commands run from the recorded primary checkout, or from
`TRK_HOME` for unassociated work. For argv and Herdr profiles, restore the
original definition in its original scope if it changes or goes missing. A
later checkout override cannot take over a run launched with a user profile.
Rex uses the run's own server and block binding. Attach/focus, send, resume,
gate wakes and GC never reselect from today's `use` order. Keep the original
profiles needed by active, waiting and historical
attempts; do not repurpose an old profile name for a different launcher. A current
default, terminal spelling or matching title does not establish original-profile
provenance. Missing or ambiguous historical evidence stays unknown, not permission
to borrow another profile's operations. Changing defaults does not migrate attempts.

Profiles accept `available`, `start`, `attach`, `send`, `exists`, `focus`,
`close` and `rename` argv arrays. Built-in drivers supply start; argv profiles
require a nonempty `start`. Other operations can be omitted, but their capabilities
are then unavailable: for argv and Herdr profiles, human resume and automatic
wakes require a nonempty `send` on the pinned profile, never another from `use`.
The Rex driver supplies its own delivery path.
Missing attach, send, close and rename commands are skipped where optional;
see [session liveness](sessions.md) for `exists` and driver behavior.
Entries remain separate arguments, with substitutions `{name}` (session address), `{cwd}`,
`{shell_command}` (launch command including directory and environment), `{text}`
and `{title}`. By default (`start_output = "line"`), start's first stdout line
replaces the generated session name; empty stdout retains it. With
`start_output = "json"`, stdout must be a JSON object with a nonempty string
`address`; an invalid response retains the claim and reports an error to avoid
launching a duplicate session. Inspect the claim and launcher before retrying;
see [failed-launch recovery](sessions.md#interrupted-launches). Stderr is diagnostics, never
a session address.

Pass the compiled `{cwd}` and `{shell_command}` through unchanged. The managed
harness needs the resolved absolute `TRK_HOME`, `TRK_ACTOR` and `TRK_RUN_ID`,
including after a shell or directory change. Do not pin a claim generation or
derive a tracker from the terminal's cwd. The [workflow](sessions.md#workspaces-and-configuration-targets)
may start in an issue worktree, a primary checkout or isolated per-run scratch.
The launcher must not substitute the caller's directory or home.

The hc seed uses `hc run --json --bg` and `start_output = "json"` to bind the
terminal object's address. Existing configs are preserved on install: add
`start_output = "json"` under `[launcher.profiles.hc]` and `--json` to its `hc run` argv
when upgrading; custom profiles keep their existing contract unless opted in.
The tmux seed requests a stable session ID so rename does not break later operations.
Legacy retry settings on `[launcher]` apply unless overridden on the profile.

Each profile can set `name = "trk-{id}"`, `name_max = 32` and
`name_chars = "a-z0-9_-"` (the defaults). Templates accept `{id}` (exact issue ID),
`{project}` (primary checkout basename, empty without a repository), `{agent}`
and `{type}`. For example, `trk-{id}` can generate `trk-04kq7` for issue
`04kq7`. That terminal name is **not** an issue ID. `{project}-{id}` can help
distinguish repository launches, but basenames need not be unique.
Names are ASCII-lowercased, characters outside `name_chars` become `-`, and the
result is limited to `name_max` characters. Character sets accept inclusive ranges
and literal characters; a trailing `-` is literal. Changing naming rules does not
rename existing sessions: later operations use the address recorded on the claim.

`driver = "herdr"` supplies Herdr's start, exists, focus, close and rename defaults;
the seed's attach and send still use `hc`. Worktree and scratch runs open a new
space named with the issue title and rooted in the launch directory. Runs in
the primary checkout use shared placement: named issue tabs in a matching
local space, not one selected by focus or display name.
Herdr uses the first live terminal cwd in tab order and consults
the creation folder only when no live terminal cwd is available. Git subdirectories
of the primary tree match even without `.trk/`; a linked worktree does not.
Space matching does not change the run's working directory or select a tracker.
No dashboard mod is needed. With no matching space, the first launch creates
the project space with the issue as its first named tab; later launches reuse it.
If several spaces match, inspect `herdr-app ls` and run
`TRK_HERDR_SPACE=SPACE_ID trk run ID` from your shell. The hint is honored
only for a matching local project. See [old panel cleanup](herdr.md).
Shared placement verifies the returned terminal in the expected
tab and space, not the space's creation folder.
JSON includes the actual terminal address and `placement` (`visible` or `failed`).
Observation timeout warns without ending the session. An uncertain creation
response retains the claim and never starts a duplicate session. When Herdr is
unavailable, selection tries the next profile in `[launcher] use`.

#### Qualified local Rex

Explicit Rex profiles support only native `omp`, `claude`, `codex` and `pi`
invocations. Arbitrary commands and shell wrappers are not supported.

To select Rex explicitly for manual runs and worker dispatch, choose a profile
with `driver = "rex"` and an explicit local Unix endpoint:

```toml
[launcher]
use = ["local-rex"]

[launcher.profiles.local-rex]
driver = "rex"
server = "unix:///absolute/path/to/rex/server.sock"
```

Copy the endpoint from `rex whoami --json`; keep percent-encoding in the URI.
Rex must already be running and support API revision 31 or later, window
idempotency keys, background focus, terminal command/cwd/environment options,
full-ID resolution, paste events and owned-block close. The bounded real
four-harness qualification matrix and optional setup walkthrough are in
[your first managed run](first-managed-run.md).
A missing CLI, unavailable endpoint or unsupported capability is an actionable
failure, never permission to launch on another server or fall through to another
profile. `--dry-run` performs no Rex calls and creates no claims, bindings or files.

Each new manual CLI run resolves the invoking terminal's full `REX_BLOCK`
on the configured endpoint and opens a background window in the session that
currently contains that pane. Moving the pane changes where subsequent manual
runs open. No project session is created or remembered, and historical
project-session bindings are ignored. Missing, invalid or unavailable caller
identity refuses these launches instead of choosing another session.
For browser launches, select a profile and choose **Check destination**. Rex
uses the issue's primary checkout folder name (or `trk-independent` for
independent issues). The preview shows whether launch will create or reuse
that exact session name on the selected profile's server. Each launch opens
its own issue tab. Duplicate Rex labels, same-named project folders and a
project folder named `trk-independent` are refused rather than guessed.

Workers own separate durable destinations. The first human `trk worker start NAME`
with a selected Rex profile captures the invoking live pane's full session ID,
endpoint, host ID and server instance ID before enabling admissions. The binding
lives in the installation database (`TRK_HOME/trk.db`), in
`worker_rex_destination`, not in the pane or shared supervisor environment.
The row records the selected launcher name qualified by its defining scope.
A different profile, including a checkout override with the same spelling
and endpoint, cannot use this binding. A user worker cannot borrow a checkout
worker's destination. Use a checkout worker for a checkout-specific Rex
profile. Historical destinations without a profile require a human rebind.
Restarting a worker validates and reuses its binding without resolving a new
`REX_BLOCK`. Closing or moving the original pane, renaming the destination, or
starting another worker from another session does not retarget it.

Inspect the recorded destination without contacting Rex:

```sh
trk worker destination backend --json               # user worker
trk worker destination backend --repo ../api --json # API worker
```

Only a human can replace it, from a live pane in the intended session on the
configured Rex server:

```sh
trk worker destination backend --repo ../api --rebind --json
```

Omit `--repo` to rebind the user worker instead. Rebind does not start or stop
workers or the queue. It changes placement only for new launches; existing runs
retain their pinned server, session and block.
Missing sessions, changed server identities and configured-endpoint mismatches
refuse new worker launches with explicit human rebind guidance, never a name-based
lookup or silent fallback. Each run records its own session and block for later
lifecycle operations.
Both launch preflight and the run-bound bootstrap validate the resolved working
directory, including for runs in scratch. Rex's fallback to a home directory
is never accepted.

The run ID is the creation idempotency key. Rex's replay cache is short-lived;
trk does not retry an uncertain creation request. Before starting the harness,
the bootstrap atomically registers its actual `REX_BLOCK`. A successful launch
waits for this registration, not harness readiness or acknowledgement. A second
bootstrap for the same run is refused even in the same block after a restart.

Inspect `trk show ID --with runs,claims --json` for the pinned endpoint, server
identity, session, window and registered block. A lost reply can recover from
registration. Otherwise the claim and worker capacity remain reserved, including
after lease expiry, with diagnostics. A crash after registration but before
starting the harness is also uncertain; absence of harness output is not proof
that retrying is safe. Confirmed failures before creation release the reservation.
Never release an uncertain run until its recorded resources are reconciled and
no delayed bootstrap can start.

Select the matching standard harness (`std.harnesses.omp`, `.claude-code`,
`.codex` or `.pi`) or an explicitly configured compatible native harness. The compiled command
preserves configured model, reasoning, environment, instruction files and
briefing arguments; trk does not substitute an embedded runtime.
Later `send`, condition wakes and human resume paste marked text through Rex's
explicit paste event, then send Enter to the pinned endpoint and registered block.
This avoids native paste-burst heuristics swallowing Enter; it is not a timing
guess or a harness-setting override. Success means launcher delivery only, not
harness acknowledgement, conversation identity or completion.

Use **Desktop notifications** for new attention items in a paired browser
tab. `W` opens Automation for queue diagnostics. Viewing an issue does not
dismiss attention; resolving the underlying state does.

### Browser terminal

**Terminal** in the paired dashboard connects to the recorded local Rex
shell block, without Rex.app Remote Control. It is not a new launcher.
The tested stream pair is Rex **1.0.1** (API 31, `rex.data.terminal.v1`)
and bundled **libghostty-vt 1.1.0** (small WebAssembly build). No extra
install or bridge is needed. GHOSTSNP v1 snapshots are not guaranteed
compatible across releases. [Retest the pair](development.md#terminal-release-check)
before changing either version.

If unavailable, check `trk runs ID --json` on the launcher host. Verify the
original server and profile before trying **Refresh session**. Do not change
launchers or start a second run to reconnect. Other launchers retain their
own attach and message routes; resume still requires a verified live terminal.

`trk attach ID` selects the pinned block's current session and
tab in Rex.app, including while its issue is waiting. This needs a connected app
with Remote Control enabled. `REX_CLIENT` explicitly selects the app. Otherwise,
attach uses the invoking terminal's connected app owner when the caller is
uniquely identifiable, or the sole connected app. It never chooses the app from
the target issue. If the caller is unknown or shared by several apps, attach
shows client choices: list IDs with `rex client ls` and run
`REX_CLIENT=CLIENT_ID trk attach ID`. Server-side terminal presence alone
does not prove visibility.

Legacy tmux, hc and Herdr remain supported for new runs. Existing configurations
keep their launcher selection; only unconfigured fresh installs gain the preference.
Existing sessions retain their recorded launcher, endpoint, block and delivery path;
changing configuration does not migrate them. Historical pi-host runs and inbox
records remain readable, but the removed runtime cannot be launched or restored.
Their delivery is never redirected to terminal input.
History inspection (`trk show ID --with runs,claims --json`, `trk log` and
`trk inbox`) does not require the old launcher or Rex to be online. Native Rex
delivery adds no pi-host inbox acknowledgement/completion or conversation-restore
parity; a retained transcript or live block does not restore harness state.

Rex reap and manual/queued GC re-attest the recorded local server and resolve only
the run's full owned block ID, even after its tab moves or is renamed. GC closes
only that block, preserving user splits, other runs and their containing session.
Missing identities, unreachable or changed servers and ambiguous replies remain
unknown, never proof of absence. Dry-run probes but does not close resources.
Pending launches retain their claims and worker reservations. Unconfigured
lifecycle operations remain unavailable.

#### Guarantees and unsupported operations

| Launcher/path | Harness support | Wake and human resume | Cleanup boundary |
| --- | --- | --- | --- |
| Qualified local Rex | Native OMP, Claude, Codex and Pi; see the versioned qualification matrix above | Re-attested original local server and registered live block; no creation or uncertain-input retries | Only the owned full block ID; unrelated splits and moved tabs are preserved |
| Seeded tmux | Configured terminal harnesses, including the four native harnesses | Pinned session ID, `exists` and `send`; still only terminal delivery | Recorded tmux session; keep unrelated work outside that session |
| Seeded hc | Configured terminal harnesses, including the four native harnesses | Seed supplies start/attach/send, not `exists`; configure a trustworthy probe **before launch** for automatic wake, human resume and reap | Seed has no close operation; unsupported cleanup is skipped |
| Herdr driver | Configured terminal harnesses | Exact terminal discovery plus pinned send operation | Ownership-aware native pane/space cleanup |
| Foreground / `--print` | Configured executable in the current terminal / preparation only | No durable launcher destination or unattended wake guarantee | No launcher resource established |

For every launcher, a terminal address or successful paste/send is **not** proof
of conversation identity, receipt, acknowledgement or completion. Native Rex
qualification is not a new unattended guarantee for tmux, hc, custom adapters or
future harness versions. Legacy send retries can repeat input after an ambiguous
failure; native Rex never retries uncertain input.

For recovery, compare `trk show ID --with runs,claims --json` and the recorded
plan in `trk show ID --verbose --json` with the actual workspace and launcher.
Changing directories, moving a checkout or editing configuration cannot
retarget a retained run. Missing operations cannot be borrowed from another profile.
For unknown liveness, inspect the original terminal directly. Restore the
independently verified original endpoint/profile where possible; do not treat
unknown as gone or live.
Resolve native authentication, trust or modal prompts yourself. A changed Rex
server instance is not authority to restart a conversation in a surviving block.
Reconcile uncertain resources before a human reopens/relaunches or releases an
attempt; preserve its work, history and unrelated resources. Use the reported
recovery hint rather than changing `use` to redirect an old attempt. Remote viewing
of local sessions is supported; distributed execution is not.

Tracking (`install`, `create`, `list`, notes and manual lifecycle) needs no launcher.
`--foreground` is attended execution; `--print` claims and prepares but starts
nothing. Neither is proof that a managed harness can receive later deliveries.

