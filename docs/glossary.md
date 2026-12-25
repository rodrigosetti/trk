# Glossary

Use these terms consistently in commands, prompts and discussion:

| Term | Meaning |
| --- | --- |
| **Installation** | One user's tracker home (`~/.trk` by default, or `TRK_HOME`), with one database, issue graph, dashboard and waiting queue. Changing directory does not switch installations. |
| **Repository** | One local Git checkout and its linked worktrees, identified by a stable ID separate from issue IDs. Distinct clones count separately, even with the same remote. |
| **Primary checkout** | The main Git worktree. Selecting a repository for work automatically trusts this checkout's optional `.trk/config.toml`, not a linked worktree's copy. No registration or approval step is needed. |
| **Unassociated issue** | Work without a repository. Omit `--repo PATH` when creating it, even inside Git. Use `repo=none` to find it; an unfiltered list includes it alongside repository work. |
| **Actor** | The identity attributed to an action: `human:<email>` or `agent:<harness>:<session-id>`. |
| **Claimant** | The actor holding an issue's active claim. A waiting session has no active claim. |
| **Release** | The claimant returns a claimed issue to `open`. Closing or waiting **ends its claim**, but is not a release action. |
| **Wake** | The waiting queue restores the original eligible session's claim from an exact gate result so it can repair or finish pending work. |
| **Resume** | Restoration authorized by a human through `trk resume`, or the original waiting agent reporting a direct human chat reply through `trk resume <ID> --chat-reply --message "verbatim human reply"`. Either can supersede an accepted wait without satisfying a gate. |
| **Gate** | An eligible named definition with typed inputs and a pinned execution contract. Its observation is `pending`, `satisfied` or `needs_attention`; execution errors are distinct. Standard and custom gates use the same protocol. |
| **Manual wait** | An accepted wait for human action, with no handler, schedule or automatic execution. |
| **Terminal** | A session's recorded launcher address. A Herdr **space** contains terminals and tabs; a **pane** is a genuine Herdr layout region, not a synonym for a session. |
| **Blocker** | An issue whose completion can make another issue ready. Only `closed` as `done` satisfies a blocker; `abandoned` never does. The blocked issue's mode requires every blocker (`all`, the default) or at least one (`any`); no blockers satisfies either mode. Say “B is **blocked by** A.” `trk dep` and JSON keys such as `deps` retain their command/API spelling. |
| **Issue ID** | Exact, case-sensitive string identifying an issue within one installation. New repository issues use a project slug, e.g. `api-04kq7`; independent issues have bare IDs. Keep the whole ID, including leading zeroes. |
| **Issue mention** | A standalone `#ID` in prose that names an existing issue. A mention is read-only, not a blocker or a `trk link` URL. |
| **Import source token** | Exact, opaque label from an import report used to disambiguate historical IDs. It is not a filesystem path or checkout basename. |
| **Cleanup** | Resource removal through `trk gc` or automatic waiting-queue cleanup. **Reap** ends claims of confirmed-gone local sessions; **lease expiry** ends expired claims. These are different operations. |
| **Landing** | Delivery under the selected policy. Standard completion gates are `local-merged` (guarded local publication) and `pr-merged` (bound PR merge evidence). |
| **Verify** | The trusted shell command configured as `[run] verify` for local landing. An empty command skips verification, not landing. |
| **Bundle** | A schema-2 manifest and its explicitly imported resources. `builtin:standard@1` identifies a public bundle API version, independent of the `schema = 2` grammar version. |
| **Composition** | An explicitly selected type catalog, routes and bindings. Imports expose names; `use` activates a composition. |
| **Turn** | One period of agent work ending in a tracker action such as close, wait or release. |

Wake and resume normally continue an existing session. Only a human opting in
with `trk resume --start-if-gone` can start a replacement through resume, and
only when the original session is confirmed gone locally.

## Distinctions in practice

- “The claimant releases the issue” means `claimed → open`. “The session waits and ends its claim” means `claimed → waiting`.
- “The gate needed attention, so the queue woke the session” is automatic. “The human resumed the session with a decision” is human-driven. `trk send` only delivers text: it does neither.
- “The gate returned pending” means the issue stays waiting for another scheduled observation. A handler's nonzero exit, including 75, is an execution error, not a pending observation.
- Observation, accepted wait identity, completion receipts and claim-bound delivery are separate. Delivery does not prove completion; failed delivery cannot reopen a replacement claim.
- An issue's repository says which checkout it belongs to. Its **workspace** is where a run works: for example, an isolated Git worktree for a change, or a private session directory for independent research.
- “B is blocked by A” describes issue readiness. A Rust crate's software dependencies and operating-system file ownership retain their ordinary technical meanings.
- “Cleanup removed the terminal and worktree” does not mean “reap ran.” Reap handles claims of ended sessions; lease expiry does not require a dead terminal.
- A worker reservation cancelled before launch ends its claim without ending a session: no session started. `worker tick` admits work once; `worker start` enables ongoing admissions. Neither tick nor worker start enables waiting checks.

Internal symbols, historical storage values and migration examples may retain older spellings. They are API or compatibility details, not alternative prose terms.
