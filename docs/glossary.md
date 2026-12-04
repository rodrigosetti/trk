# Glossary

Use these terms consistently in commands, prompts and discussion:

| Term | Meaning |
| --- | --- |
| **Actor** | The identity attributed to an action: `human:<email>` or `agent:<harness>:<session-id>`. |
| **Claimant** | The actor holding an issue's active claim. A waiting session has no active claim. |
| **Release** | The claimant returns a claimed issue to `open`. Closing or waiting **ends its claim**, but is not a release action. |
| **Wake** | The waiting queue restores the original eligible live waiting session's claim after a condition result so that session can continue. |
| **Resume** | Restoration of a live waiting session's claim, authorized by a human through `trk resume`, or by the same session reporting an actual human chat reply through `trk resume <ID> --chat-reply --message "verbatim human reply"` when enabled for a wait without a condition. |
| **Condition** | A noninteractive, repeat-safe shell command run later by the **waiting queue**. Exit 0 passes, exit 75 requests a **retry**, and other exits or a timeout fail. |
| **Terminal** | A session's recorded launcher address. A Herdr **space** contains terminals and tabs; a **pane** is a genuine Herdr layout region, not a synonym for a session. |
| **Blocker** | An issue whose completion can make another issue ready. Only `closed` as `done` satisfies a blocker; `abandoned` never does. The blocked issue's mode requires every blocker (`all`, the default) or at least one (`any`); no blockers satisfies either mode. Say “B is **blocked by** A.” `trk dep` and JSON keys such as `deps` retain their command/API spelling. |
| **Cleanup** | Resource removal through `trk gc` or automatic waiting-queue cleanup. **Reap** ends claims of confirmed-gone local sessions; **lease expiry** ends expired claims. These are different operations. |
| **Landing** | Delivery into the base branch. The built-in landing kinds are `merge` (local delivery) and `pr` (pull-request delivery). |
| **Verify** | The opaque shell command configured as `[run] verify`, also exposed as `TRK_VERIFY`. An empty command skips verification, not the local landing merge. |
| **Bundle** | A schema-2 manifest and its explicitly imported resources. `builtin:standard@1` identifies a public bundle API version, independent of the `schema = 2` grammar version. |
| **Composition** | An explicitly selected type catalog, routes and bindings. Imports expose names; `use` activates a composition. |
| **Preset** | Legacy installation terminology; `--preset` and `--list-presets` are compatibility aliases for `--bundle` and `--list-bundles`. |
| **Turn** | One period of agent work ending in a tracker action such as close, wait or release. |

Wake and resume continue an existing live session; neither starts a new one.

## Distinctions in practice

- “The claimant releases the issue” means `claimed → open`. “The session waits and ends its claim” means `claimed → waiting`.
- “The condition failed, so the queue woke the session” is automatic. “The human resumed the session with a decision” is human-driven. `trk send` only delivers text: it does neither.
- “The condition exited 75: retry” means the issue stays waiting until another scheduled attempt. A failed verification command is a failure even if that command exits 75.
- “B is blocked by A” describes issue readiness. A Rust crate's software dependencies and operating-system file ownership retain their ordinary technical meanings.
- “Cleanup removed the terminal and worktree” does not mean “reap ran.” Reap handles claims of ended sessions; lease expiry does not require a dead terminal.

Internal symbols, historical storage values and migration examples may retain older spellings. They are API or compatibility details, not alternative prose terms.
