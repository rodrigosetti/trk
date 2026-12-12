# Your first managed run (optional)

Tracking issues needs neither Rex nor an agent. Keep using the
[tracker-only workflow](issues.md#quick-start) if that is all you need. This guide
adds one native agent session, a real repository change, and a verified local
merge. Run the operator commands below from **your own human shell**, not inside
an agent's inherited `TRK_ACTOR` environment.

## 1. Prepare the local machine

- Install [trk](install-upgrade.md), Git, Rex with its `rex` CLI, and `omp`.
  Start Rex on this machine and run the following commands from a live Rex
  terminal. New manual runs open in the session containing that terminal;
  dashboards use their inherited `REX_BLOCK`. A worker's first human start
  captures that session as its durable destination; later starts reuse it.
  Native Rex requires API revision 31 or later, window idempotency keys,
  background focus, and terminal command/cwd/environment support. It does not
  support arbitrary harness commands or shell wrappers.
- Use a trusted Git repository with an existing commit and configured
  `user.name` and `user.email`. Keep the primary checkout clean and on the base
  branch that will receive the change. Local landing is not a PR review gate.
- Open `omp` interactively as the same OS user first. Authenticate with the
  provider, confirm access to the configured model, review repository trust and
  permissions, and resolve onboarding or modal prompts yourself. Quit that
  session before launching the tracked one. Installing a harness or accepting
  terminal input does not complete authentication or consent.
- Make `trk`, `rex`, `omp`, Git and the verification tools available on the
  **headless worker/supervisor PATH**, not just through interactive shell aliases
  or shell startup files. Launch supervision from that prepared environment;
  an already-running supervisor does not acquire a changed shell environment.
  Keep credentials available to that same local account. Never put secrets in
  issue text or the launcher endpoint.

In the environment from which you will start runs or workers:

```sh
command -v trk rex omp git
rex whoami --json
```

Copy the reported **local Unix endpoint**, preserving URI percent-encoding. Do
not substitute a remote server, a window title, or an endpoint guessed from the
current terminal. Workers, Rex, the repository and queue execute locally; remote
viewing of that local session is fine, but this is not distributed execution.

### Qualification boundary

The native lifecycle was exercised on **Rex 1.0.1, API 31**, with these harnesses:

| Native harness | Qualified version | Observed lifecycle |
| --- | --- | --- |
| OMP | 19.4.6 | Launch, wait, human attach/resume, failure wake, pass wake, GC |
| Claude Code | 2.1.335 | Same lifecycle |
| Codex | 0.172.0 | Same lifecycle |
| Pi | 1.5.2 | Same lifecycle |

Qualification also covered pinned routing after a Codex window was moved/renamed
and the profile endpoint changed, preservation of unrelated panes, an unavailable
explicit endpoint with no fallback, and a lost real session-creation response
retaining worker capacity through lease expiry. See the
[native Rex contract](launchers.md) for prerequisites and recovery. These are
bounded observations of named versions, not a promise that every model, machine,
permission policy or future harness release will run unattended. OpenCode and
arbitrary wrappers are not part of this native Rex matrix.

## 2. Review project configuration

For a new project, from its primary checkout:

```sh
trk install --bundle local
```

Already tracking here? Review the existing configuration instead of reseeding it.
Ordinary installation preserves supported configuration and user-selected profile order;
`--force` is not a migration tool. Unversioned projects are refused without writes:
explicitly adopt [schema 2](config-schema-2.md), rather than mixing new tables
into old grammar. Minimal schema-2 projects need explicit launch resources.

For schema 2, these are the relevant shapes in `.trk/config.toml`. **Edit the
existing keys/tables**, retain the rest of your configuration and other launcher
profiles, and replace the endpoint with the value you inspected above:

```toml
schema = 2
use = "std.compositions.local"

[imports]
std = "builtin:standard@1"

[compute]
default = "std.compute.normal"

[launcher]
use = ["rex"]

[launcher.profiles.rex]
driver = "rex"
server = "unix:///absolute/path/to/rex/server.sock"
```

On a fresh built-in install, a detected native default harness and no shared
launcher choice allow discovery of an already-running **local** Rex; setup does
not start Rex. It re-attests the returned explicit Unix endpoint and checks the
required API, creation and lifecycle capabilities before putting profile `rex`
first. Supported legacy profiles remain available. Existing project configs and
profile order stay unchanged; shared `launcher.use` and profiles are inherited,
not shadowed by generated seeds. Guided agent setup offers an explicit choice;
guided tracking-only setup does not probe launchers. None of these probes proves
provider authentication, repository trust or harness readiness.

This is an explicit Rex selection for the walkthrough; inspect what installation
actually wrote rather than assuming it selected Rex. `std.compute.normal` uses
native OMP; the standard small/standard/hard bindings also use OMP. Review the
[compute adapters](standard-compute.md) when selecting another harness/model.
A failed explicit Rex endpoint is an error, **not** permission to use another
server or silently fall through to tmux/hc. Existing runs keep their recorded
launcher and pinned endpoint/block even if you change these settings later.

Set `[run] base` to your actual receiving branch and `[run] verify` to a short,
real check of this change, including dependency setup if needed. For the Python
example below, assuming `main` is the receiving branch and pytest is installed:

```toml
[run]
base = "main"
verify = "python -m pytest -q tests/test_slug.py"
```

Do not replace a project's existing verification policy with this example.
The queue integrates the current base into the issue worktree, verifies that
combined result, and then fast-forwards the guarded primary checkout.
**An empty `verify` skips verification, not the merge.** The command must be
noninteractive and fit within `[queue] timeout` (default ten minutes).

## 3. File and launch one small change

Choose a genuine, bounded bug in your repository. This example assumes an
existing Python `slugify` helper in `src/app/slug.py` and existing tests in
`tests/test_slug.py`; adapt the paths and expected behavior to your real code,
not a new demo scaffold. Discover the active type's required fields first:

```sh
trk fields --type change --json
trk create "Trim surrounding whitespace in slugify" --type change \
  --field scope="Update src/app/slug.py so slugify trims surrounding whitespace before its existing normalization; add regression cases in tests/test_slug.py. Preserve other normalization behavior." \
  --field acceptance_criteria="slugify('  Hello World  ') equals slugify('Hello World'); tabs and newlines at the edges behave the same way; existing slug tests still pass." --json
```

Use the returned issue ID instead of `orch-4kq` below. Separating creation from
launch makes the first handoff easy to inspect:

```sh
trk run orch-4kq --dry-run --full --json
trk run orch-4kq --json
trk sessions --json
trk show orch-4kq --with runs,claims --json
```

Review the dry-run's harness, model, instructions, workspace and landing policy.
It does not contact Rex or prove provider access. The real run claims the issue,
creates/reuses its issue branch and worktree, and starts the compiled native
harness. The real run returns a compact receipt; use `--full` only when the full
plan is needed. Briefing delivery is not harness acknowledgement or completion.
Inspect the actual session, not just the launch result:

```sh
trk attach orch-4kq
```

Resolve any remaining trust, authentication or approval prompts yourself. For a
tracker wait requesting your decision, authorize continuation from your human
shell, for example:

```sh
trk resume orch-4kq --message "Use the existing normalization rules; continue with the whitespace fix." --json
```

Resume restores the same eligible live waiting session; it does not create a
replacement. `trk send` only delivers text and does not restore a claim. A Rex
endpoint/block identifies a terminal destination, **not a harness conversation**.
Successful send/resume means launcher delivery, not harness receipt,
acknowledgement or completion. Check the session and tracker state afterward.

## 4. Inspect and actually land through the queue

For this first run, leave automatic checks off until you inspect the proposed
landing. Check `trk queue status --json`; if already enabled, stopping it is a
human decision affecting all waiting issues in this project. Also account for
any manually running watcher. The agent commits its scoped change and submits
`local-merged` gate with `trk wait --gate local-merged`; it must not close as done
merely because it has a commit.

Once waiting, inspect its diff, accepted gate identity, inputs and evidence.
The gate invokes the trusted verification command before guarded publication:

```sh
trk show orch-4kq --json
trk queue run orch-4kq --dry-run --json
trk queue run orch-4kq --json
trk show orch-4kq --json
```

The real queue pass, not the dry-run, performs verification and the local merge.
With the standard landing gate, `passed` means matching completion evidence
closed the issue as done. Confirm the change is now in your primary checkout.
`woken` means repair work was delivered to the restored original session;
`replaced` means the queue started a replacement for repair. `failed` means
the issue reopened. Inspect exact evidence and the current claim rather than
assuming completion. A prerequisite or supported `--on-pass wake` gate
instead returns `pass_woken`, `pass_replaced` or `pass_reopened`: satisfaction
permits remaining work, not closure.

After this first inspected landing, you may opt into automatic queue passes:

```sh
trk queue start --json       # human-only; enables execution of waiting conditions
trk queue status --json
# Later, to disable automatic checks:
trk queue stop --json
```

Start success can mean supervisor-only startup; look for a live runner, not just
enabled intent. Starting workers does not start the queue, and starting the queue
does not start workers. An explicit-ID pass does not collect resources. When
finished, preview `trk gc orch-4kq --dry-run --json` before requesting cleanup;
normal non-ID queue passes also perform eligible cleanup after the grace period.

## Alternatives and recovery

- **Same selection everywhere:** single CLI runs, batches, worker dispatch and
  dashboard starts use the same configured launcher selection. Before enabling
  [workers](sessions.md#named-workers), check their headless environment and
  preview selection with `trk worker tick NAME --dry-run --json`. A worker
  preview is not a launcher/authentication test. With Rex selected, the first
  human `trk worker start NAME` captures the intended live pane's session in
  the tracker's SQLite `worker_rex_destination` table. Each worker owns its
  destination independently of the shared supervisor; restarts reuse it even
  after the original pane closes. Inspect with `trk worker destination NAME --json`.
  To change only future launches, run `trk worker destination NAME --rebind --json`
  from a live pane in the intended session on the configured server. Rebind is
  human-only, does not enable or disable workers or queue checks, and leaves
  existing runs unchanged. Ordinary manual runs still follow their invoking pane.
- **Explicit tmux or hc remains valid for new runs:** retain the corresponding
  `[launcher.profiles.tmux]` / `[launcher.profiles.hc]` definitions and deliberately
  set `[launcher] use = ["tmux"]` or `["hc"]`. This is not recovery by rerouting an
  old Rex run. Preserve original named profiles and endpoint bindings for retained
  attempts. See [launcher profiles](launchers.md).
- **Foreground is interactive:** `trk run orch-4kq --foreground` uses your current
  terminal, not a durable Rex destination. It is useful for attended work, not a
  guarantee of later attach/send/wake/resume support after exit.
- **Prepared is not running:** `--print` claims and writes session files but does
  not launch the harness. `--dry-run` does neither. Neither establishes an
  unattended lifecycle or proves the harness accepted its briefing.
- **Unsupported operation:** inspect the pinned profile and run diagnostics.
  Missing attach/send/liveness/close support cannot be supplied by today's
  default launcher. Inspect the original terminal directly where possible;
  repair that profile or have a human reopen a waiting issue for a new tracked
  run only after reconciling the old session. Historical pi-host runs remain
  readable but cannot be resumed through a terminal fallback.
- **Unavailable endpoint or uncertain launch:** restore the recorded local Rex
  endpoint and inspect `trk show orch-4kq --with runs,claims --json`. A lost
  creation reply can leave a live or delayed bootstrap; its claim and worker
  slot can remain reserved through expiry. Do not blindly retry, release,
  force-claim or create a replacement. Follow the diagnostic and reconcile
  recorded resources first; see [Rex recovery](launchers.md).
