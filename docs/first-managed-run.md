# Your first managed run (optional)

Tracking issues needs neither Rex nor an agent. Keep using the
[tracker-only workflow](issues.md#quick-start) if that is all you need. This guide
adds one native agent session, a real repository change, and a verified local
merge. Run the operator commands below from **your own human shell**, not inside
an agent's inherited environment. Already using project trackers? Follow the
[human cutover runbook](install-upgrade.md#human-cutover-runbook) before
replacing a binary or starting new work.

## 1. Prepare the local machine

- Install the [per-user trk executable](install-upgrade.md#installation),
  Git, Rex with its `rex` CLI, and `omp`.
  Start Rex on this machine and run the following commands from a live Rex
  terminal. New manual runs open in the session containing that terminal;
  browser launches open a new tab in a Rex session named for the issue's
  primary checkout folder. A worker's first human start captures its invoking
  session as its durable destination; later starts reuse it.
  Native Rex requires API revision 31 or later, window idempotency keys,
  background focus, and terminal command/cwd/environment support. It does not
  support arbitrary harness commands or shell wrappers.
- Use a trusted Git repository with an existing commit and configured
  `user.name` and `user.email`. Work from the primary checkout root, clean
  and on the receiving branch. No registration or remote is required.
  Local landing is not a PR review gate.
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

## 2. Review installation and checkout configuration

Initialize a **new user installation** once, from any directory. Skip this
command if already installed. If using a nondefault tracker, set the same
absolute `TRK_HOME` in every operator shell and service before continuing:

```sh
trk install --bundle local
```

Check `trk whoami --json` for the intended home (default `~/.trk`), database,
human actor and shared skill. If the actor is missing, set `[user] email` in
the user config. The default skill is `~/.agents/skills/trk`, even with a
custom `TRK_HOME`; check that an old checkout-local copy doesn't shadow it.
No `trk install` is needed in the repository.

Before selecting the checkout, review its primary `.trk/config.toml`, imports,
launcher profiles and executable resources if present. Selection **automatically
trusts** that configuration without a prompt, even when Git ignores it.
Subdirectories and linked worktrees select the same primary checkout; a second
clone is distinct. A repository override can change the workflow, harness or
launcher you would otherwise get from the user configuration.

These are the relevant user settings in `~/.trk/config.toml` (or
`$TRK_HOME/config.toml`). **Edit existing keys/tables**, retain the rest of
your configuration and other launcher profiles, and use the inspected
endpoint. These defaults affect other work too. Do not repurpose a profile
used by retained attempts or change an existing delivery policy just for
this walkthrough.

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

On a fresh built-in install, a detected native default harness allows discovery
of an already-running **local** Rex; setup does not start Rex. It re-attests
the returned explicit Unix endpoint and checks the
required API, creation and lifecycle capabilities before putting profile `rex`
first. Supported legacy profiles remain available. Existing configuration
and profile order stay unchanged. Guided agent setup offers an explicit choice;
guided tracking-only setup does not probe launchers. None of these probes proves
provider authentication, repository trust or harness readiness.

This is an explicit Rex selection for the walkthrough; inspect what installation
actually wrote rather than assuming it selected Rex. `std.compute.normal` uses
native OMP; the standard small/standard/hard bindings also use OMP. Review the
[compute adapters](standard-compute.md) when selecting another harness/model.
A failed explicit Rex endpoint is an error, **not** permission to use another
server or silently fall through to tmux/hc. Existing runs keep their recorded
launcher and pinned endpoint/block even if you change these settings later.

In the primary checkout's optional `.trk/config.toml`, set `[run] base`
to your actual receiving branch and `[run] verify` to a short,
real check of this change, including dependency setup if needed. For the Python
example below, assuming `main` is the receiving branch and pytest is installed:

```toml
schema = 2

[run]
base = "main"
verify = "python -m pytest -q tests/test_slug.py"
```

Do not replace existing verification policy with this example. If you
create the optional manifest, commit reviewed configuration through the
repository's usual process or keep a private file locally excluded from Git.
Do not stage secrets. Check `git status -sb` for a clean receiving checkout
before filing. The queue integrates the current base into the issue worktree,
verifies that combined result, and fast-forwards the guarded primary checkout.
**An empty `verify` skips verification, not the merge.** Keep the command
noninteractive and within the standard `local-merged` gate's ten-minute timeout.

From the primary checkout root, compare the two contexts and inspect automation
**before filing**:

```sh
trk whoami --json
trk whoami --repo . --json
trk agent check --repo . --json
trk worker list --json
trk worker list --repo . --json
trk queue status --json
```

Expect the same home and database, `repository: null` without selection and
the intended primary path with `--repo .`. A checkout not yet used for work
can have a null repository ID. Resolve diagnostics before continuing.
For an inspected first run, keep matching installation and repository workers
and automatic queue passes off. Otherwise a worker can claim the issue before
your preview or the queue can publish the change before you inspect it.
Coordinate any pause as a human: there is **one queue for the installation**.
Account for scheduled ticks and manual watchers too.

## 3. File and launch one small change

Choose a genuine, bounded bug in your repository. This example assumes an
existing Python `slugify` helper in `src/app/slug.py` and existing tests in
`tests/test_slug.py`; adapt the paths and expected behavior to your real code,
not a new demo scaffold. Discover the active type's required fields first.
Pass `--repo .` on **both** commands. Without it, even in this directory,
`trk fields` and `trk create` use the independent context (standard default
`research`); `change` requires a repository. Follow-up issues never inherit
the association automatically.

```sh
trk fields --repo . --type change --json
trk create "Trim surrounding whitespace in slugify" --repo . --type change \
  --field scope="Update src/app/slug.py so slugify trims surrounding whitespace before its existing normalization; add regression cases in tests/test_slug.py. Preserve other normalization behavior." \
  --field acceptance_criteria="slugify('  Hello World  ') equals slugify('Hello World'); tabs and newlines at the edges behave the same way; existing slug tests still pass." --json
```

Use the returned `data.id` instead of `04kq7` below. It is the **complete
prefix-free string**, including the leading zero. `trk list` and `trk ready`
span one graph. `trk ready --repo .` filters that view, not its dependencies.
Check readiness and the stored repository before launch:

```sh
trk show 04kq7 --json
trk run 04kq7 --dry-run --full --json
```

Check the dry-run's repository, base, harness, model, instructions, workspace
and local landing policy. Stop if any differ from what you reviewed. The
preview does not contact Rex or prove provider access. Issue commands follow
the stored association, even when invoked from another checkout; do not
pass `--repo` again. From the intended live Rex terminal, start just this ID:

```sh
trk run 04kq7 --json
trk sessions --json
trk show 04kq7 --with runs,claims --json
```

The real run claims the issue, creates or reuses its worktree and branch, and
starts the compiled native harness. By default the worktree is under
`~/.trk/worktrees/<repository-id>/04kq7` (relative to the selected home);
`trk/04kq7` is a Git branch name, not an issue ID. The real run returns a
compact receipt; use `--full` only when the full plan is needed. Briefing
delivery is not harness acknowledgement or completion.
Inspect the actual session, not just the launch result:

```sh
trk attach 04kq7
```

Resolve any remaining trust, authentication or approval prompts yourself. For a
tracker wait requesting your decision, authorize continuation from your human
shell, for example:

```sh
trk resume 04kq7 --message "Use the existing normalization rules; continue with the whitespace fix." --json
```

Resume restores the same eligible live waiting session; it does not create a
replacement. `trk send` only delivers text and does not restore a claim. A Rex
endpoint/block identifies a terminal destination, **not a harness conversation**.
Successful send/resume means launcher delivery, not harness receipt,
acknowledgement or completion. Check the session and tracker state afterward.

## 4. Inspect and actually land through the queue

The agent commits its scoped change and submits the `local-merged` gate
with `trk wait 04kq7 --gate local-merged --reason "Ready for verified local landing"`.
That is the **agent's** step; do not submit it on the agent's behalf.
A commit alone is not completion.

Once waiting, inspect the diff, accepted gate, inputs and evidence. Check
`waiting.context` for the expected primary checkout, worktree, base and
verification command. The queue uses the accepted context, not the directory
where you run it. Changing today's configuration does not retarget that wait.

```sh
trk show 04kq7 --json
trk queue run 04kq7 --dry-run --json
```

Only when satisfied, authorize the real pass. It can publish the change or
wake a session for repair:

```sh
trk queue run 04kq7 --json
trk show 04kq7 --json
```

The real queue pass, not the dry-run, performs verification and the local
merge. With the standard landing gate, `passed` means matching completion
evidence closed the issue as done. Check `gate_result`, the repository and
published revision, and confirm the change is in your primary checkout.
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
enabled intent. Workers and the queue have independent switches. Every local
server start resumes both if enabled. Even an issue read or dashboard can
start the server and trigger automatic merges.
An explicit-ID pass does not collect resources. When
finished, preview `trk gc 04kq7 --dry-run --json` before requesting cleanup;
normal non-ID queue passes also perform eligible cleanup after the grace period.

## Alternatives and recovery

- **Selection follows the issue:** single CLI runs, batches, worker dispatch
  and dashboard starts resolve the issue's own configuration. Before enabling
  [workers](sessions.md#named-workers), check their headless environment and
  preview selection with `trk worker tick NAME --dry-run --json`. For a repository
  worker include `--repo PATH` on every worker command, including the preview.
  Installation workers can match ready issues across repositories; repository
  workers stay local. A preview is not a launcher/authentication test. With Rex
  selected, the first human `trk worker start NAME` captures the intended live
  pane's session. Each worker owns its destination independently of the shared
  supervisor; restarts reuse it even after the original pane closes. For a
  repository worker inspect `trk worker destination NAME --repo . --json`.
  To change only future launches, run `trk worker destination NAME --repo . --rebind --json`
  from a live pane in the intended session on the configured server. Rebind is
  human-only, does not enable or disable workers or queue checks, and leaves
  existing runs unchanged. Ordinary manual runs still follow their invoking pane.
- **Explicit tmux or hc remains valid for new runs:** retain the corresponding
  `[launcher.profiles.tmux]` / `[launcher.profiles.hc]` definitions and deliberately
  set `[launcher] use = ["tmux"]` or `["hc"]`. This is not recovery by rerouting an
  old Rex run. Preserve original named profiles and endpoint bindings for retained
  attempts. See [launcher profiles](launchers.md).
- **Foreground is interactive:** `trk run 04kq7 --foreground` uses your current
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
- **Missing or moved checkout:** inspect `trk repo list --json` and
  `trk runs 04kq7 --json`. History survives a missing checkout; another clone
  or a different current directory cannot replace it. Restore the original
  path for live work. After a physical move and once quiescent, use
  `trk repo move OLD_PATH NEW_PATH` only for the same checkout. It does not
  move existing worktrees or rewrite accepted evidence.
- **Unavailable endpoint or uncertain launch:** restore the recorded local Rex
  endpoint and inspect `trk show 04kq7 --with runs,claims --json`. A lost
  creation reply can leave a live or delayed bootstrap; its claim and worker
  slot can remain reserved through expiry. Do not blindly retry, release,
  force-claim or create a replacement. Follow the diagnostic and reconcile
  recorded resources first; see [Rex recovery](launchers.md).
