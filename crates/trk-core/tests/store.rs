//! Store-level tests of the four-state machine.

#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

mod common;

use trk_core::gate::{GateObservation, GateOutcome};
use trk_core::model::OnPass;
use trk_core::ops::{CheckResult, ClaimOpts, Edit, NewIssue, WaitOpts};
use trk_core::view::With;
use trk_core::waits::GateEvidence;
use trk_core::{Code, Ctx, State, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";
const AGENT: &str = "agent:omp:s1";
const AGENT2: &str = "agent:omp:s2";

fn ts(s: &str) -> jiff::Timestamp {
    s.parse().unwrap()
}

fn store_at(dir: &tempfile::TempDir, now: &str) -> Store {
    let opts = StoreOpts {
        now: Some(ts(now)),
        known_types: vec!["change".into(), "research".into(), "review".into()],
        ..Default::default()
    };
    Store::install(&dir.path().join("trk.db"), opts).unwrap()
}

fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let s = store_at(&dir, "2026-11-20T10:00:00Z");
    (dir, s)
}

fn new(title: &str) -> NewIssue {
    NewIssue {
        title: title.into(),
        description: "why and what".into(),
        ..Default::default()
    }
}

fn create(s: &mut Store, title: &str) -> String {
    s.write(HUMAN, false, |c| c.create(new(title))).unwrap()
}

fn state(s: &Store, id: &str) -> State {
    s.read(None, |c| c.issue(id)).unwrap().state
}

fn claim(s: &mut Store, actor: &str, id: &str) {
    s.write(actor, false, |c| {
        c.claim(
            id,
            ClaimOpts {
                worktree: Some("/tmp/wt".into()),
                ..Default::default()
            },
        )
    })
    .unwrap();
}

fn wait(s: &mut Store, actor: &str, id: &str, gate: Option<&str>, reason: Option<&str>) {
    s.write(actor, false, |c| {
        if let Some(name) = gate {
            let mut gate = common::gate(name, OnPass::Close);
            gate.schedule.next_check_at = c.now.to_string();
            c.wait_gated(id, reason.unwrap_or("Complete the pending work"), gate)
        } else {
            c.wait(
                id,
                WaitOpts {
                    reason: reason.map(String::from),
                    ..Default::default()
                },
            )
        }
    })
    .unwrap();
}

fn record(s: &mut Store, id: &str, observation: &GateObservation) -> CheckResult {
    s.write(HUMAN, false, |c| {
        common::record_evidence(
            c,
            id,
            GateEvidence::Observation {
                observation: observation.clone(),
            },
            None,
        )
    })
    .unwrap()
}

fn ids(s: &Store, q: &str) -> Vec<String> {
    s.read(Some(HUMAN), |c| c.list(q, None, None))
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect()
}

fn check_lock(store: &Store) -> Option<trk_core::ops::CheckLock> {
    store.read(None, |ctx: &Ctx<'_>| ctx.check_lock()).unwrap()
}

fn ops_of(s: &Store, id: &str) -> Vec<String> {
    s.read(None, |c| c.events(id))
        .unwrap()
        .into_iter()
        .map(|e| e.op)
        .collect()
}

#[test]
fn read_snapshot_allows_another_writable_store_to_commit() {
    let (dir, mut reader) = setup();
    let id = create(&mut reader, "Original");
    let mut writer = Store::open(&dir.path().join("trk.db"), reader.opts.clone()).unwrap();
    for store in [&reader, &writer] {
        store
            .conn()
            .busy_timeout(std::time::Duration::ZERO)
            .unwrap();
    }

    reader
        .read(None, |c| {
            assert_eq!(c.issue(&id)?.title, "Original");
            writer.write(HUMAN, false, |c| {
                c.edit(
                    &id,
                    Edit {
                        title: Some("Updated".into()),
                        ..Default::default()
                    },
                )
            })?;
            assert_eq!(c.issue(&id)?.title, "Original");
            Ok(())
        })
        .unwrap();

    assert_eq!(
        reader.read(None, |c| c.issue(&id)).unwrap().title,
        "Updated"
    );
}

#[test]
fn difficulty_create_values_and_attributed_history() {
    let (_d, mut s) = setup();
    for difficulty in [None, Some("small"), Some("standard"), Some("hard")] {
        let id = s
            .write(AGENT, false, |c| {
                c.create(NewIssue {
                    difficulty: difficulty.map(String::from),
                    ..new("Authored estimate")
                })
            })
            .unwrap();
        assert_eq!(
            s.read(None, |c| c.issue(&id))
                .unwrap()
                .difficulty
                .as_deref(),
            difficulty
        );
        let expected = serde_json::json!(difficulty);
        let view = s.read(None, |c| c.show(&id, With::default())).unwrap();
        assert_eq!(view.get("difficulty"), Some(&expected));
        let events = s.read(None, |c| c.events(&id)).unwrap();
        assert_eq!(events[0].op, "create");
        assert_eq!(events[0].actor, AGENT);
        assert_eq!(events[0].payload.get("difficulty"), Some(&expected));
    }
}

#[test]
fn difficulty_edit_clear_and_noop_preserve_priority_and_order() {
    let (_d, mut s) = setup();
    let urgent = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                priority: Some("P0".into()),
                difficulty: Some("small".into()),
                ..new("Urgent small")
            })
        })
        .unwrap();
    let old = create(&mut s, "Old");
    s.opts.now = Some(ts("2026-11-20T11:00:00Z"));
    let recent = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                priority: Some("P3".into()),
                difficulty: Some("hard".into()),
                ..new("Recent hard")
            })
        })
        .unwrap();
    let expected_order = vec![urgent, old.clone(), recent];
    let mut previous: Option<&str> = None;
    for difficulty in [Some("hard"), Some("small"), Some("standard"), None] {
        let changes = s
            .write(AGENT, false, |c| {
                c.edit(
                    &old,
                    Edit {
                        difficulty: Some(difficulty.map(String::from)),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        assert_eq!(
            changes["difficulty"],
            serde_json::json!({"from": previous, "to": difficulty})
        );
        let issue = s.read(None, |c| c.issue(&old)).unwrap();
        assert_eq!(issue.difficulty.as_deref(), difficulty);
        assert_eq!(issue.priority, "P2");
        assert_eq!(ids(&s, "ready"), expected_order);
        let events = s.read(None, |c| c.events(&old)).unwrap();
        let event = events.last().unwrap();
        assert_eq!(event.actor, AGENT);
        assert_eq!(event.op, "set");
        assert_eq!(event.payload["changes"], serde_json::json!(changes));
        s.opts.now = Some(s.now() + jiff::SignedDuration::from_secs(1));
        for edit in [
            Edit::default(),
            Edit {
                difficulty: Some(difficulty.map(String::from)),
                ..Default::default()
            },
        ] {
            assert!(
                s.write(AGENT, false, |c| c.edit(&old, edit))
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(s.read(None, |c| c.issue(&old)).unwrap(), issue);
        assert_eq!(s.read(None, |c| c.events(&old)).unwrap(), events);
        previous = difficulty;
    }
}

#[test]
fn invalid_difficulty_rolls_back_create_edit_and_transaction() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Unchanged");
    let before = s.read(None, |c| c.issue(&id)).unwrap();
    let history = s.read(None, |c| c.events(&id)).unwrap();
    for invalid in ["", "Small", "STANDARD", " hard", "hard ", "unknown"] {
        let error = s
            .write(AGENT, false, |c| {
                c.note(&id, "Must roll back", None)?;
                c.create(NewIssue {
                    difficulty: Some(invalid.into()),
                    ..new("Rejected")
                })
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        let error = s
            .write(AGENT, false, |c| {
                c.note(&id, "Must also roll back", None)?;
                c.edit(
                    &id,
                    Edit {
                        title: Some("Rejected title".into()),
                        priority: Some("P0".into()),
                        difficulty: Some(Some(invalid.into())),
                        ..Default::default()
                    },
                )
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        assert_eq!(s.read(None, |c| c.issue(&id)).unwrap(), before);
        assert_eq!(s.read(None, |c| c.events(&id)).unwrap(), history);
        assert_eq!(ids(&s, ""), vec![id.clone()]);
    }
}

#[test]
fn create_defaults_and_validation() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "First");
    assert_eq!(id.len(), 5);
    assert!(
        id.bytes()
            .all(|c| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&c))
    );
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Open);
    assert_eq!(i.priority, "P2");
    assert_eq!(i.blocker_mode, trk_core::model::BlockerMode::All);
    assert_eq!(
        i.issue_type,
        trk_core::config::IssuesSection::default().default_type
    );
    let e = s.write(HUMAN, false, |c| c.create(new("  "))).unwrap_err();
    assert_eq!(e.code(), Code::InvalidField);
    let e = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                priority: Some("P9".into()),
                ..new("x")
            })
        })
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidField);
    // A fixed id is kept, and cannot be reused.
    let fixed = NewIssue {
        id: Some("00abc".into()),
        ..new("Explicit identity")
    };
    assert_eq!(
        s.write(HUMAN, false, |c| c.create(fixed.clone())).unwrap(),
        "00abc"
    );
    assert!(s.write(HUMAN, false, |c| c.create(fixed.clone())).is_err());
    assert_eq!(s.read(None, |c| c.resolve_id("00abc")).unwrap(), "00abc");
    assert_eq!(
        s.read(None, |c| c.resolve_id("abc")).unwrap_err().code(),
        Code::NotFound
    );
}

#[test]
fn opening_keeps_legacy_keys_and_relationships_exact() {
    let (dir, mut store) = setup();
    let blocker = create(&mut store, "Blocker");
    // A persisted pre-cutover key, not a new issue admitted by the API.
    store.conn().execute(
        "INSERT INTO issue(id,title,state,created_by,created_at,updated_at)
         SELECT 'orch-abc','Legacy','open',created_by,created_at,updated_at FROM issue WHERE id = ?1",
        [&blocker],
    ).unwrap();
    store
        .write(HUMAN, false, |c| c.dep_add(&blocker, "orch-abc"))
        .unwrap();
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    store
        .read(None, |c| {
            let issue = c.show(
                "orch-abc",
                With {
                    deps: true,
                    ..Default::default()
                },
            )?;
            assert_eq!(issue["id"], "orch-abc");
            assert_eq!(issue["deps"]["blocked_by"][0]["id"], blocker);
            assert_eq!(c.resolve_id("abc").unwrap_err().code(), Code::NotFound);
            Ok(())
        })
        .unwrap();
}

#[test]
fn configured_default_type_and_explicit_override() {
    let dir = tempfile::tempdir().unwrap();
    let opts = StoreOpts {
        default_type: "investigation".into(),
        known_types: vec!["investigation".into(), "documentation".into()],
        ..Default::default()
    };
    let mut s = Store::install(&dir.path().join("trk.db"), opts).unwrap();
    let default_id = create(&mut s, "Use configured type");
    let explicit_id = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                issue_type: Some("documentation".into()),
                ..new("Use explicit type")
            })
        })
        .unwrap();
    assert_eq!(
        s.read(None, |c| c.issue(&default_id)).unwrap().issue_type,
        "investigation"
    );
    assert_eq!(
        s.read(None, |c| c.issue(&explicit_id)).unwrap().issue_type,
        "documentation"
    );
}

#[test]
fn ready_means_open_with_every_blocker_completed() {
    let (_d, mut s) = setup();
    let a = create(&mut s, "A");
    let b = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                blocked_by: vec![a.clone()],
                ..new("B")
            })
        })
        .unwrap();
    assert_eq!(ids(&s, "ready"), vec![a.clone()]);
    assert_eq!(ids(&s, "blocked"), vec![b.clone()]);
    let error = s
        .write(HUMAN, false, |c| c.claim(&b, ClaimOpts::default()))
        .unwrap_err();
    assert_eq!(error.code(), Code::Blocked);

    // A waiting blocker still blocks: its work has not landed yet.
    claim(&mut s, HUMAN, &a);
    wait(&mut s, HUMAN, &a, Some("true"), None);
    assert_eq!(ids(&s, "ready"), [] as [std::string::String; 0]);
    let v = s.read(None, |c| c.show(&b, With::default())).unwrap();
    assert_eq!(v["derived"]["ready"], false);
    assert_eq!(v["derived"]["blocked_by"][0], a.as_str());
    assert_eq!(v["derived"]["progress"]["closed"], 0);

    assert_eq!(
        record(
            &mut s,
            &a,
            &common::observation(GateOutcome::Satisfied, "done")
        ),
        CheckResult::Passed
    );
    assert_eq!(ids(&s, "ready"), vec![b.clone()]);
    let v = s.read(None, |c| c.show(&b, With::default())).unwrap();
    assert_eq!(v["derived"]["progress"]["closed"], 1);
}

#[test]
fn ready_is_ordered_by_priority_then_age() {
    let (_d, mut s) = setup();
    let old = create(&mut s, "old");
    s.opts.now = Some(ts("2026-11-20T11:00:00Z"));
    let recent = create(&mut s, "recent");
    s.opts.now = Some(ts("2026-11-20T12:00:00Z"));
    let urgent = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                priority: Some("p0".into()),
                ..new("urgent")
            })
        })
        .unwrap();
    assert_eq!(ids(&s, "ready"), vec![urgent.clone(), old, recent.clone()]);
    assert_eq!(ids(&s, "priority=p0"), vec![urgent]);
    let ch = s
        .write(HUMAN, false, |c| {
            c.edit(
                &recent,
                Edit {
                    priority: Some("P1".into()),
                    title: Some("recent".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(ch.len(), 1);
    assert_eq!(ch["priority"]["to"], "P1");
    assert_eq!(ids(&s, "ready")[1], recent);
}

#[test]
fn claim_close_and_claimant_rules() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    assert_eq!(state(&s, &id), State::Claimed);
    assert_eq!(ids(&s, "ready"), [] as [std::string::String; 0]);
    let e = s
        .write(AGENT2, false, |c| c.claim(&id, ClaimOpts::default()))
        .unwrap_err();
    assert_eq!(e.code(), Code::ClaimedByOther);
    // Cross-issue collaboration does not transfer lifecycle ownership.
    s.write(AGENT2, false, |c| c.note(&id, "hi", None)).unwrap();
    assert_eq!(
        s.write(AGENT2, false, |c| c.close(&id, "done", None, false))
            .unwrap_err()
            .code(),
        Code::NotPermitted
    );
    // A human needs --force to close someone else's claim.
    let e = s
        .write(HUMAN, false, |c| c.close(&id, "done", None, false))
        .unwrap_err();
    assert_eq!(e.code(), Code::NotClaimant);
    let e = s
        .write(AGENT, false, |c| c.close(&id, "merged", None, false))
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidField);
    s.write(AGENT, false, |c| {
        c.close(&id, "done", Some("shipped"), false)
    })
    .unwrap();
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Closed);
    assert_eq!(i.close_reason.as_deref(), Some("done"));
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    let claims = s.read(None, |c| c.claims(&id)).unwrap();
    assert_eq!(claims[0].release_reason.as_deref(), Some("closed"));
    assert_eq!(ids(&s, "reason=done"), vec![id.clone()]);
    let e = s
        .write(HUMAN, false, |c| c.close(&id, "done", None, false))
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidState);
    // Reopen brings it back.
    s.write(HUMAN, false, |c| c.reopen(&id, Some("not actually done")))
        .unwrap();
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Open);
    assert_eq!(i.close_reason, None);
    assert_eq!(i.closed_at, None);
}

#[test]
fn release_steal_and_cancel() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    s.write(AGENT, false, |c| c.release_claim(&id, false, Some("stuck")))
        .unwrap();
    assert_eq!(state(&s, &id), State::Open);
    claim(&mut s, AGENT, &id);
    s.write(HUMAN, false, |c| {
        c.claim(
            &id,
            ClaimOpts {
                force: true,
                ..Default::default()
            },
        )
    })
    .unwrap();
    assert_eq!(state(&s, &id), State::Claimed);
    let claims = s.read(None, |c| c.claims(&id)).unwrap();
    assert_eq!(claims[1].release_reason.as_deref(), Some("stolen"));
    assert_eq!(claims[2].actor, HUMAN);
    // An open issue can be cancelled without a claim.
    let other = create(&mut s, "Never mind");
    s.write(HUMAN, false, |c| c.close(&other, "abandoned", None, false))
        .unwrap();
    assert_eq!(ids(&s, "reason=abandoned"), vec![other]);
}

#[test]
fn launched_actor_cannot_bypass_reclaim_guard_with_metadata_or_steal() {
    for binding in ["agent", "terminal", "launcher"] {
        let (_d, mut s) = setup();
        let id = create(&mut s, "Launched work");
        let mut opts = ClaimOpts::default();
        match binding {
            "agent" => opts.agent = Some("implementer".into()),
            "terminal" => opts.terminal = Some("original".into()),
            "launcher" => opts.launcher = Some("herdr".into()),
            _ => unreachable!(),
        }
        let original = s.write(AGENT, false, |c| c.claim(&id, opts)).unwrap();
        // Even an explicit rebind may not silently replace the active route.
        for released in [false, true] {
            if released {
                s.write(AGENT, false, |c| c.release_claim(&id, false, None))
                    .unwrap();
            }
            let before = s.read(None, |c| c.issue_revision(&id)).unwrap();
            let error = s
                .write(AGENT, false, |c| {
                    c.claim(
                        &id,
                        ClaimOpts {
                            force: true,
                            agent: Some("implementer".into()),
                            terminal: Some("unverified".into()),
                            launcher: Some("herdr".into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap_err();
            assert_eq!(error.code(), Code::NotPermitted, "{binding}: {error}");
            assert_eq!(s.read(None, |c| c.issue_revision(&id)).unwrap(), before);
            let history = s.read(None, |c| c.claims(&id)).unwrap();
            assert_eq!(history.last().unwrap().id, original.id);
            assert_eq!(history.last().unwrap().terminal, original.terminal);
        }
        // The restriction is per issue, not a global ban on this actor.
        let other = create(&mut s, "Unrelated headless work");
        claim(&mut s, AGENT, &other);
        assert_eq!(state(&s, &other), State::Claimed);
    }
}

#[test]
fn an_expired_lease_returns_the_issue_to_open() {
    use trk_core::dashboard::Group;

    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    let original = s
        .write(AGENT, false, |c| {
            c.claim(
                &id,
                ClaimOpts {
                    worktree: Some("/tmp/wt".into()),
                    host: Some("session-host".into()),
                    agent: Some("implementer".into()),
                    terminal: Some("live-terminal".into()),
                    launcher: Some("pinned-profile".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let live_terminal = |launcher: Option<&str>, host: Option<&str>, terminal: Option<&str>| {
        assert_eq!(launcher, Some("pinned-profile"));
        assert_eq!(host, Some("session-host"));
        assert_eq!(terminal, Some("live-terminal"));
        Some(true)
    };
    s.opts.now = Some(ts("2026-11-20T10:20:00Z"));
    assert_eq!(ids(&s, "stale-lease"), Vec::<String>::new());
    s.opts.now = Some(ts("2026-11-20T10:31:00Z"));
    assert_eq!(ids(&s, "stale-lease"), vec![id.clone()]);
    let d = s.read(None, |c| c.dashboard(0, &live_terminal)).unwrap();
    let r = d.issues.iter().find(|i| i.id == id).unwrap();
    assert_eq!(r.state, State::Claimed);
    assert_eq!(r.group, Group::Attention);
    assert_eq!(r.attention, ["lease expired"]);
    let session = r.session.as_ref().unwrap();
    assert!(session.active);
    assert_eq!(session.alive, Some(true));
    let claim = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    assert_eq!(claim.id, original.id);
    assert!(claim.released_at.is_none());

    // Any unrelated write sweeps ownership, even while the terminal is alive.
    create(&mut s, "Other");
    assert_eq!(state(&s, &id), State::Open);
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    let claims = s.read(None, |c| c.claims(&id)).unwrap();
    assert_eq!(claims[0].id, original.id);
    assert!(claims[0].released_at.is_some());
    assert_eq!(claims[0].release_reason.as_deref(), Some("expired"));
    assert_eq!(claims[0].terminal, original.terminal);
    assert!(ops_of(&s, &id).contains(&"release".to_string()));
    let d = s
        .read(None, |c| {
            c.dashboard(0, &|_, _, _| {
                panic!("released terminals must not be probed")
            })
        })
        .unwrap();
    let r = d.issues.iter().find(|i| i.id == id).unwrap();
    assert_eq!(r.state, State::Open);
    assert_eq!(r.group, Group::Attention);
    assert_eq!(r.attention, ["lease expired; claim ended"]);
    assert!(r.session.is_none());
}

#[test]
fn dashboard_reports_a_confirmed_reap_as_an_ended_session() {
    use trk_core::dashboard::Group;

    let (_d, mut s) = setup();
    let id = create(&mut s, "Ended work");
    claim(&mut s, AGENT, &id);
    let d = s
        .read(None, |c| c.dashboard(0, &|_, _, _| Some(false)))
        .unwrap();
    let r = d.issues.iter().find(|i| i.id == id).unwrap();
    assert_eq!(r.attention, ["session ended; reap to release"]);
    s.write(HUMAN, false, |c| c.reap(&id, "Terminal confirmed gone"))
        .unwrap();
    let d = s
        .read(None, |c| {
            c.dashboard(0, &|_, _, _| panic!("reaped terminals must not be probed"))
        })
        .unwrap();
    let r = d.issues.iter().find(|i| i.id == id).unwrap();
    assert_eq!(r.state, State::Open);
    assert_eq!(r.group, Group::Attention);
    assert_eq!(r.attention, ["session ended; claim reaped"]);
    assert!(r.session.is_none());
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
}

#[test]
fn waiting_ends_the_claim_and_keeps_the_worktree() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    // Only a claimed issue can start waiting.
    let e = s
        .write(HUMAN, false, |c| {
            c.wait_gated(&id, "Complete work", common::gate("ready", OnPass::Close))
        })
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidState);
    claim(&mut s, AGENT, &id);
    // Neither a check nor a reason says nothing.
    let e = s
        .write(AGENT, false, |c| c.wait(&id, WaitOpts::default()))
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidField);
    s.write(AGENT, false, |c| {
        let mut gate = common::gate("merge-ready", OnPass::Close);
        gate.schedule.interval_seconds = 120;
        gate.schedule.next_check_at = c.now.to_string();
        c.wait_gated(&id, "merge into main", gate)
    })
    .unwrap();
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Waiting);
    assert_eq!(i.wait_cwd.as_deref(), Some("/tmp/wt"));
    assert_eq!(i.check_interval, Some(120));
    assert_eq!(i.next_check_at.as_deref(), Some("2026-11-20T10:00:00Z"));
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    let claims = s.read(None, |c| c.claims(&id)).unwrap();
    assert_eq!(claims[0].release_reason.as_deref(), Some("waiting"));
    let v = s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(v["waiting"]["gate"], "merge-ready");
    assert_eq!(v["waiting"]["schedule"]["interval_seconds"], 120);
    assert_eq!(v["waiting"]["next_run_at"], "2026-11-20T10:00:00Z");
    assert!(v["waiting"]["last_run_at"].is_null());
    for legacy in ["check", "next_check_at", "last_check_at", "last_check_exit"] {
        assert!(v["waiting"].get(legacy).is_none(), "{legacy}");
    }
    let runs = serde_json::to_value(s.read(None, |c: &Ctx<'_>| c.runs()).unwrap()).unwrap();
    assert_eq!(runs[0]["waiting"], v["waiting"]);
    let events = s.read(None, |c| c.events(&id)).unwrap();
    let waiting = events.iter().find(|event| event.op == "wait").unwrap();
    assert_eq!(waiting.payload["gate"], "merge-ready");
    assert!(waiting.payload.get("check").is_none());
    assert_eq!(ids(&s, "next-run<=2026-11-20T10:00:00Z"), vec![id.clone()]);
    assert_eq!(v["derived"]["due"], true);
    assert_eq!(ids(&s, "due"), vec![id.clone()]);
    // The waiting session may keep notes without reclaiming the issue.
    s.write(AGENT, false, |c| c.note(&id, "review addressed", None))
        .unwrap();
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    // A waiting issue cannot be claimed; a human changes its check in place.
    let e = s
        .write(HUMAN, false, |c| c.claim(&id, ClaimOpts::default()))
        .unwrap_err();
    assert_eq!(e.code(), Code::InvalidState);
    wait(&mut s, HUMAN, &id, Some("true"), None);
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert!(s.read(None, |c| c.accepted_wait(&id)).unwrap().is_some());
    assert_eq!(i.wait_cwd.as_deref(), Some("/tmp/wt"));
    assert_eq!(i.check_interval, Some(300));
}

#[test]
fn waiting_ends_lifecycle_ownership_but_not_collaboration() {
    for transition in ["close", "reopen", "pass", "fail"] {
        let (_d, mut s) = setup();
        let id = create(&mut s, "Waiting work");
        claim(&mut s, AGENT, &id);
        wait(&mut s, AGENT, &id, Some("check"), Some("review"));
        let follow = || NewIssue {
            followup_of: Some(id.clone()),
            ..new("Follow-up")
        };
        s.write(AGENT, false, |c| c.create(follow())).unwrap();
        s.write(AGENT2, false, |c| c.note(&id, "another session", None))
            .unwrap();
        s.write(AGENT2, false, |c| c.create(follow())).unwrap();
        assert_eq!(
            s.write(AGENT, false, |c| c.close(&id, "done", None, false))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        assert_eq!(
            s.write(AGENT, false, |c| c.wait(&id, WaitOpts::default()))
                .unwrap_err()
                .code(),
            Code::NotPermitted
        );
        s.write(AGENT, false, |c| {
            c.edit(
                &id,
                Edit {
                    title: Some("Updated while waiting".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
        let runs = s.read(None, |c: &Ctx<'_>| c.runs()).unwrap();
        assert_eq!(runs[0].claim.actor, AGENT);
        assert_eq!(runs[0].state, State::Waiting);
        match transition {
            "close" => s
                .write(HUMAN, false, |c| c.close(&id, "done", None, false))
                .unwrap(),
            "reopen" => s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap(),
            "pass" => assert_eq!(
                record(
                    &mut s,
                    &id,
                    &common::observation(GateOutcome::Satisfied, "done")
                ),
                CheckResult::Passed
            ),
            "fail" => assert_eq!(
                record(
                    &mut s,
                    &id,
                    &common::observation(GateOutcome::NeedsAttention, "repair")
                ),
                CheckResult::Failed
            ),
            _ => unreachable!(),
        }
        assert!(s.read(None, |c| c.session_claim(&id)).unwrap().is_none());
        assert!(s.read(None, |c: &Ctx<'_>| c.runs()).unwrap().is_empty());
        s.write(AGENT, false, |c| c.note(&id, "after waiting", None))
            .unwrap();
        s.write(AGENT, false, |c| c.create(follow())).unwrap();
    }
}

#[test]
fn collaboration_does_not_change_the_latest_waiting_session() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    wait(&mut s, AGENT, &id, None, Some("first review"));
    s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
    claim(&mut s, AGENT2, &id);
    assert_eq!(
        s.read(None, |c| c.session_claim(&id))
            .unwrap()
            .unwrap()
            .actor,
        AGENT2
    );
    wait(&mut s, AGENT2, &id, None, Some("second review"));
    s.write(AGENT2, false, |c| c.note(&id, "current session", None))
        .unwrap();
    s.write(AGENT, false, |c| c.note(&id, "earlier collaborator", None))
        .unwrap();
    let runs = s.read(None, |c: &Ctx<'_>| c.runs()).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].claim.actor, AGENT2);
    assert_eq!(runs[0].state, State::Waiting);
    assert_eq!(
        s.read(None, |c| c.session_claim(&id))
            .unwrap()
            .unwrap()
            .actor,
        AGENT2
    );
}

#[test]
fn a_gate_passes_retries_or_fails() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    wait(&mut s, AGENT, &id, Some("pr-merged"), Some("PR 12 merged"));
    s.opts.now = Some(ts("2026-11-20T10:01:00Z"));
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::Pending, "still open")
        ),
        CheckResult::Retry
    );
    let issue = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(issue.state, State::Waiting);
    assert_eq!(issue.next_check_at.as_deref(), Some("2026-11-20T10:06:00Z"));
    assert_eq!(issue.updated_at, "2026-11-20T10:00:00Z");
    assert_eq!(
        s.read(None, |c| c.check_queue(false)).unwrap(),
        [] as [trk_core::model::Issue; 0]
    );
    assert_eq!(s.read(None, |c| c.check_queue(true)).unwrap().len(), 1);
    s.opts.now = Some(ts("2026-11-20T10:06:00Z"));
    assert_eq!(s.read(None, |c| c.check_queue(false)).unwrap().len(), 1);
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::NeedsAttention, "merge conflict")
        ),
        CheckResult::Failed
    );
    assert_eq!(state(&s, &id), State::Open);
    let shown = s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(
        shown["gate_result"]["evidence"]["observation"]["summary"],
        "merge conflict"
    );
    assert_eq!(
        shown["gate_result"]["accepted"]["pending_work"],
        "PR 12 merged"
    );
    assert_eq!(ids(&s, "ready"), vec![id.clone()]);
    claim(&mut s, AGENT2, &id);
    wait(&mut s, AGENT2, &id, Some("pr-merged"), None);
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::Satisfied, "merged")
        ),
        CheckResult::Passed
    );
    let issue = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(issue.state, State::Closed);
    assert_eq!(issue.close_reason.as_deref(), Some("done"));
}

#[test]
fn a_failed_check_restores_the_waiting_session_with_a_fresh_claim() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    let original = s
        .write(AGENT, false, |c| {
            c.claim(
                &id,
                ClaimOpts {
                    lease: Some(jiff::SignedDuration::from_hours(2)),
                    worktree: Some("/tmp/session-worktree".into()),
                    host: Some("session-host".into()),
                    agent: Some("implementer".into()),
                    terminal: Some("session-terminal".into()),
                    launcher: Some("local-terminal".into()),
                    on_behalf_of: Some(HUMAN.into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    wait(&mut s, AGENT, &id, Some("merge"), Some("land the branch"));
    let history = s.read(None, |c| c.claims(&id)).unwrap();
    s.opts.now = Some(ts("2026-11-20T13:00:00Z"));

    let result = s
        .write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::NeedsAttention, "merge conflict"),
                },
                Some(original.id),
            )
        })
        .unwrap();
    let CheckResult::Woken { claim } = result else {
        panic!("expected a restored claim, got {result:?}");
    };
    assert_eq!(result.as_str(), "woken");
    assert_ne!(claim, original.id);
    let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    assert_eq!(active.id, claim);
    assert_eq!(active.actor, original.actor);
    assert_eq!(active.on_behalf_of, original.on_behalf_of);
    assert_eq!(active.worktree, original.worktree);
    assert_eq!(active.host, original.host);
    assert_eq!(active.agent, original.agent);
    assert_eq!(active.terminal, original.terminal);
    assert_eq!(active.launcher, original.launcher);
    assert_eq!(
        s.read(None, |c: &Ctx<'_>| c.runs()).unwrap()[0]
            .claim
            .launcher
            .as_deref(),
        Some("local-terminal")
    );
    assert_eq!(active.claimed_at, "2026-11-20T13:00:00Z");
    assert_eq!(active.lease_until.as_deref(), Some("2026-11-20T13:30:00Z"));
    assert!(active.released_at.is_none());
    assert!(active.release_reason.is_none());
    let claims = s.read(None, |c| c.claims(&id)).unwrap();
    assert_eq!(claims.len(), 2);
    assert_eq!(claims[0], history[0]);
    let issue = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(issue.state, State::Claimed);
    assert!(issue.waiting_reason.is_none());
    assert!(issue.check_interval.is_none());
    assert!(issue.next_check_at.is_none());
    assert!(issue.last_check_at.is_none());
    assert!(issue.wait_cwd.is_none());

    let events = s.read(None, |c| c.events(&id)).unwrap();
    let restored = events
        .iter()
        .rev()
        .find(|event| event.op == "claim")
        .unwrap();
    assert_eq!(restored.actor, HUMAN);
    assert_eq!(restored.payload["claimant"], AGENT);
    assert_eq!(restored.payload["claim"], claim);
    assert_eq!(restored.payload["resumed_from"], original.id);
    assert_eq!(restored.payload["from"], "waiting");
    assert_eq!(restored.payload["launcher"], "local-terminal");
    assert_eq!(restored.payload["restoration_cause"]["kind"], "gate_result");
    let cause = &restored.payload["restoration_cause"];
    let evidence = s
        .read(None, |c| {
            c.gate_result(cause["result_id"].as_str().unwrap())
        })
        .unwrap();
    assert_eq!(evidence.accepted.pending_work, "land the branch");
    assert!(!events.iter().any(|e| e.op == "reopen"));
    // The original actor can immediately work on the issue again.
    s.write(AGENT, false, |c| c.note(&id, "resolving", None))
        .unwrap();
}

#[test]
fn wake_cap_persists_across_waits_and_store_reopens() {
    let (d, mut s) = setup();
    s.opts.max_wakes = 2;
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    for count in 1..=2 {
        let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
        wait(&mut s, AGENT, &id, Some("merge"), None);
        assert_eq!(
            s.read(None, |c| c.issue(&id)).unwrap().wake_count,
            count - 1
        );
        let result = s
            .write(HUMAN, false, |c| {
                common::record_evidence(
                    c,
                    &id,
                    GateEvidence::Observation {
                        observation: common::observation(GateOutcome::NeedsAttention, "conflict"),
                    },
                    Some(active.id),
                )
            })
            .unwrap();
        assert!(matches!(result, CheckResult::Woken { .. }));
        claim(&mut s, AGENT, &id);
        assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, count);
    }
    let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait(&mut s, AGENT, &id, Some("merge"), None);
    let opts = StoreOpts {
        now: s.opts.now,
        max_wakes: 2,
        ..Default::default()
    };
    drop(s);
    let mut s = Store::open(&d.path().join("trk.db"), opts).unwrap();
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 2);
    assert_eq!(
        s.write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::NeedsAttention, "final conflict"),
                },
                Some(active.id),
            )
        })
        .unwrap(),
        CheckResult::Failed
    );
    assert_eq!(state(&s, &id), State::Open);
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 2);
    assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
    assert_eq!(s.read(None, |c| c.claims(&id)).unwrap().len(), 3);
    let shown = s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["gate_result"]["disposition"]["disposition"], "failed");
    assert_eq!(
        shown["gate_result"]["evidence"]["observation"]["summary"],
        "final conflict"
    );
    claim(&mut s, AGENT, &id);
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 0);
}

#[test]
fn stealing_a_resumed_claim_starts_a_fresh_wake_budget() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait(&mut s, AGENT, &id, Some("merge"), None);
    assert!(matches!(
        s.write(HUMAN, false, |c| {
            common::record(c, &id, GateOutcome::NeedsAttention, Some(active.id))
        })
        .unwrap(),
        CheckResult::Woken { .. }
    ));
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 1);
    s.write(AGENT2, false, |c| {
        c.claim(
            &id,
            ClaimOpts {
                force: true,
                ..Default::default()
            },
        )
    })
    .unwrap();
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 0);
}

#[test]
fn zero_wake_cap_reopens_without_restoring_a_live_candidate() {
    let (_d, mut s) = setup();
    s.opts.max_wakes = 0;
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait(&mut s, AGENT, &id, Some("merge"), None);
    assert_eq!(
        s.write(HUMAN, false, |c| {
            common::record(c, &id, GateOutcome::NeedsAttention, Some(active.id))
        })
        .unwrap(),
        CheckResult::Failed
    );
    assert_eq!(state(&s, &id), State::Open);
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 0);
    assert_eq!(s.read(None, |c| c.claims(&id)).unwrap().len(), 1);
}

#[test]
fn stale_or_foreign_resume_candidates_reopen_instead() {
    let (_d, mut s) = setup();
    let foreign = create(&mut s, "Other");
    claim(&mut s, AGENT, &foreign);
    let foreign_claim = s.read(None, |c| c.active_claim(&foreign)).unwrap().unwrap();
    wait(&mut s, AGENT, &foreign, Some("merge"), None);

    for candidate in [None, Some(foreign_claim.id), Some(i64::MAX)] {
        let id = create(&mut s, "Work");
        claim(&mut s, AGENT, &id);
        let stale = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
        wait(&mut s, AGENT, &id, Some("merge"), None);
        s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
        claim(&mut s, AGENT2, &id);
        wait(&mut s, AGENT2, &id, Some("merge"), None);
        let history = s.read(None, |c| c.claims(&id)).unwrap();
        let candidate = candidate.or(Some(stale.id));
        assert_eq!(
            s.write(HUMAN, false, |c| {
                common::record(c, &id, GateOutcome::NeedsAttention, candidate)
            })
            .unwrap(),
            CheckResult::Failed
        );
        assert_eq!(state(&s, &id), State::Open);
        assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
        assert_eq!(s.read(None, |c| c.claims(&id)).unwrap(), history);
    }
}

#[test]
fn passing_and_pending_gates_ignore_resume_candidates() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    claim(&mut s, AGENT, &id);
    let original = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait(&mut s, AGENT, &id, Some("merge"), None);
    for (outcome, expected) in [
        (GateOutcome::Pending, CheckResult::Retry),
        (GateOutcome::Satisfied, CheckResult::Passed),
    ] {
        assert_eq!(
            s.write(HUMAN, false, |c| common::record(
                c,
                &id,
                outcome,
                Some(original.id)
            ))
            .unwrap(),
            expected
        );
        assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
        assert_eq!(s.read(None, |c| c.claims(&id)).unwrap().len(), 1);
    }
    assert_eq!(state(&s, &id), State::Closed);
}

#[test]
fn failed_wake_delivery_only_releases_the_exact_still_active_claim() {
    let (_d, mut s) = setup();
    for transition in ["active", "open", "closed", "waiting", "replacement"] {
        let id = create(&mut s, "Work");
        claim(&mut s, AGENT, &id);
        let original = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
        assert!(
            !s.write(HUMAN, false, |c| c.check_wake_failed(&id, original.id))
                .unwrap()
        );
        assert_eq!(
            s.read(None, |c| c.active_claim(&id)).unwrap().unwrap().id,
            original.id
        );
        wait(&mut s, AGENT, &id, Some("merge"), None);
        let result = s
            .write(HUMAN, false, |c| {
                common::record_evidence(
                    c,
                    &id,
                    GateEvidence::Observation {
                        observation: common::observation(GateOutcome::NeedsAttention, "conflict"),
                    },
                    Some(original.id),
                )
            })
            .unwrap();
        let CheckResult::Woken { claim } = result else {
            panic!("expected a restored claim, got {result:?}");
        };
        // Even while claimed, a mismatched id must be a no-op.
        assert!(
            !s.write(HUMAN, false, |c| c.check_wake_failed(&id, original.id))
                .unwrap()
        );
        match transition {
            "open" => s
                .write(AGENT, false, |c| c.release_claim(&id, false, None))
                .unwrap(),
            "closed" => s
                .write(AGENT, false, |c| c.close(&id, "done", None, false))
                .unwrap(),
            "waiting" => wait(&mut s, AGENT, &id, Some("retry"), None),
            "replacement" => {
                s.write(AGENT2, false, |c| {
                    c.claim(
                        &id,
                        ClaimOpts {
                            force: true,
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
            }
            _ => {}
        }
        let issue = s.read(None, |c| c.issue(&id)).unwrap();
        let claims = s.read(None, |c| c.claims(&id)).unwrap();
        let events = s.read(None, |c| c.events(&id)).unwrap();
        let changed = s
            .write(HUMAN, false, |c| c.check_wake_failed(&id, claim))
            .unwrap();
        assert_eq!(changed, transition == "active");
        if changed {
            assert_eq!(state(&s, &id), State::Open);
            assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
            let dashboard = s.read(None, |c| c.dashboard(0, &|_, _, _| None)).unwrap();
            let row = dashboard.issues.iter().find(|row| row.id == id).unwrap();
            assert!(
                row.attention
                    .iter()
                    .any(|reason| reason == "gate needs attention; open again")
            );
            let history = s.read(None, |c| c.claims(&id)).unwrap();
            assert_eq!(history[1].release_reason.as_deref(), Some("unclaimed"));
            let events = s.read(None, |c| c.events(&id)).unwrap();
            let recent = &events[events.len() - 2..];
            assert_eq!(recent[0].op, "note");
            assert!(
                recent[0].payload["body"]
                    .as_str()
                    .unwrap()
                    .contains("could not be delivered")
            );
            assert_eq!(recent[1].op, "release");
            assert_eq!(recent[1].payload["claim"], claim);
            assert!(
                !s.write(HUMAN, false, |c| c.check_wake_failed(&id, claim))
                    .unwrap()
            );
        } else {
            assert_eq!(s.read(None, |c| c.issue(&id)).unwrap(), issue);
            assert_eq!(s.read(None, |c| c.claims(&id)).unwrap(), claims);
            let after = s.read(None, |c| c.events(&id)).unwrap();
            assert_eq!(
                after.last().unwrap().payload["wait_delivery"]["claim"],
                claim
            );
            assert_eq!(
                after
                    .iter()
                    .filter(|event| event.payload.get("wait_delivery").is_none())
                    .collect::<Vec<_>>(),
                events.iter().collect::<Vec<_>>(),
            );
        }
    }
}

#[test]
fn waiting_on_a_human_is_never_due() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Decide");
    claim(&mut s, AGENT, &id);
    wait(&mut s, AGENT, &id, None, Some("which database?"));
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Waiting);
    assert_eq!(i.next_check_at, None);
    assert_eq!(i.check_interval, None);
    assert_eq!(
        s.read(None, |c| c.check_queue(true)).unwrap(),
        [] as [trk_core::model::Issue; 0]
    );
    assert_eq!(ids(&s, "due"), [] as [std::string::String; 0]);
    assert_eq!(ids(&s, "state=waiting"), vec![id.clone()]);
    // The human answers and reopens, or closes.
    s.write(HUMAN, false, |c| c.reopen(&id, Some("SQLite")))
        .unwrap();
    assert_eq!(state(&s, &id), State::Open);
    claim(&mut s, AGENT, &id);
    wait(&mut s, AGENT, &id, None, Some("approval"));
    s.write(HUMAN, false, |c| c.close(&id, "done", None, false))
        .unwrap();
    let i = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(i.state, State::Closed);
    assert_eq!(i.waiting_reason, None);
}

#[test]
fn the_check_queue_runs_higher_priority_first() {
    let (_d, mut s) = setup();
    let mut made = vec![];
    for p in ["P2", "P0", "P1"] {
        let id = s
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    priority: Some(p.into()),
                    ..new(p)
                })
            })
            .unwrap();
        claim(&mut s, HUMAN, &id);
        wait(&mut s, HUMAN, &id, Some("true"), None);
        made.push(id);
    }
    let q: Vec<String> = s
        .read(None, |c| c.check_queue(false))
        .unwrap()
        .into_iter()
        .map(|i| i.id)
        .collect();
    assert_eq!(q, vec![made[1].clone(), made[2].clone(), made[0].clone()]);
}

#[test]
fn the_check_lock_has_one_holder() {
    let (_d, mut s) = setup();
    assert!(check_lock(&s).is_none());
    s.write(HUMAN, false, |c| c.check_lock_take(41, Some("host")))
        .unwrap();
    let (pid, host, _, process_group) = check_lock(&s).unwrap();
    assert_eq!(
        (pid, host.as_deref(), process_group),
        (41, Some("host"), None)
    );
    s.write(HUMAN, false, |c| c.check_lock_group(41, Some(51)))
        .unwrap();
    // Another pid cannot change or release the holder's subprocess group.
    s.write(HUMAN, false, |c| c.check_lock_group(42, Some(52)))
        .unwrap();
    s.write(HUMAN, false, |c| c.check_lock_release(42)).unwrap();
    let lock = check_lock(&s).unwrap();
    assert_eq!((lock.0, lock.3), (41, Some(51)));
    s.write(HUMAN, false, |c| c.check_lock_group(41, None))
        .unwrap();
    assert_eq!(check_lock(&s).unwrap().3, None);
    s.write(HUMAN, false, |c| c.check_lock_release(41)).unwrap();
    assert!(check_lock(&s).is_none());
}

#[test]
fn check_watch_reregistration_preserves_exec_identity_and_release_is_scoped() {
    let (_d, mut s) = setup();
    let pid = i64::from(std::process::id());
    let host = trk_core::system::hostname();
    s.write(HUMAN, false, |c| c.check_watch_register(pid, host))
        .unwrap();
    let started = s
        .conn()
        .query_row(
            "SELECT started_at FROM check_watch WHERE pid = ?1",
            [pid],
            |r| r.get::<_, String>(0),
        )
        .unwrap();
    // Model a slow exec: heartbeat expiry alone does not prove local PID reuse.
    s.conn()
        .execute(
            "UPDATE check_watch SET heartbeat_at = '2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    s.write(HUMAN, false, |c| c.check_watch_register(pid, host))
        .unwrap();
    let renewed = s
        .conn()
        .query_row(
            "SELECT started_at, heartbeat_at FROM check_watch WHERE pid = ?1",
            [pid],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .unwrap();
    if host.is_some() {
        assert_eq!(renewed.0, started);
    }
    assert_ne!(renewed.1, "2000-01-01T00:00:00Z");
    s.write(HUMAN, false, |c| {
        c.check_watch_register(pid, Some("other.watch.invalid"))?;
        c.check_lock_take(pid, host)?;
        c.check_watch_release(pid + 1, host)?;
        c.check_watch_release(pid, Some("nonmatching.watch.invalid"))
    })
    .unwrap();
    assert_eq!(
        s.conn()
            .query_row("SELECT count(*) FROM check_watch", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    s.write(HUMAN, false, |c| c.check_watch_release(pid, host))
        .unwrap();
    assert_eq!(
        s.conn()
            .query_row("SELECT host FROM check_watch", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "other.watch.invalid"
    );
    assert!(check_lock(&s).is_some());
}

#[test]
fn check_watch_register_resets_reused_pid_without_deleting_other_watchers() {
    let Some(host) = trk_core::system::hostname() else {
        return;
    };
    let (_d, mut s) = setup();
    let pid = i64::from(std::process::id());
    s.write(HUMAN, false, |c| c.check_watch_register(pid, Some(host)))
        .unwrap();
    s.conn()
        .execute(
            "UPDATE check_watch SET started_at = '1970-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    s.conn()
        .execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at)
         VALUES (?1, '', '2000-01-01T00:00:00Z', '2000-01-01T00:00:00Z')",
            [pid + 1],
        )
        .unwrap();
    s.write(HUMAN, false, |c| c.check_watch_register(pid, Some(host)))
        .unwrap();
    let (started, count): (String, i64) = s
        .conn()
        .query_row(
            "SELECT started_at, (SELECT count(*) FROM check_watch) FROM check_watch WHERE pid = ?1 AND host = ?2",
            rusqlite::params![pid, host],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_ne!(started, "1970-01-01T00:00:00Z");
    assert_eq!(count, 2);
}

#[test]
fn expired_unknown_host_registration_resets_start_and_empty_host_is_normalized() {
    let (_d, mut s) = setup();
    s.write(HUMAN, false, |c| c.check_watch_register(41, None))
        .unwrap();
    s.conn()
        .execute(
            "UPDATE check_watch SET started_at = '2000-01-01T00:00:00Z',
         heartbeat_at = '2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    s.write(HUMAN, false, |c| c.check_watch_register(41, Some("")))
        .unwrap();
    let (host, started, heartbeat): (String, String, String) = s
        .conn()
        .query_row(
            "SELECT host, started_at, heartbeat_at FROM check_watch",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(host, "");
    assert_ne!(started, "2000-01-01T00:00:00Z");
    assert_eq!(started, heartbeat);
    s.write(HUMAN, false, |c| c.check_watch_release(41, None))
        .unwrap();
    assert_eq!(
        s.conn()
            .query_row("SELECT count(*) FROM check_watch", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn the_check_lock_group_persists_and_replacement_clears_it() {
    let (d, mut s) = setup();
    s.write(HUMAN, false, |c| {
        c.check_lock_take(41, Some("host"))?;
        c.check_lock_group(41, Some(51))
    })
    .unwrap();
    drop(s);
    let mut s = Store::open(&d.path().join("trk.db"), StoreOpts::default()).unwrap();
    let lock = check_lock(&s).unwrap();
    assert_eq!(
        (lock.0, lock.1.as_deref(), lock.3),
        (41, Some("host"), Some(51))
    );
    s.write(HUMAN, false, |c| c.check_lock_take(42, None))
        .unwrap();
    // The old runner cannot clear or release the replacement holder.
    s.write(HUMAN, false, |c| c.check_lock_group(41, None))
        .unwrap();
    s.write(HUMAN, false, |c| c.check_lock_release(41)).unwrap();
    let lock = check_lock(&s).unwrap();
    assert_eq!((lock.0, lock.1, lock.3), (42, None, None));
}

#[test]
fn check_unlock_refuses_agents_and_changed_holders() {
    let (_d, mut s) = setup();
    assert_eq!(
        s.write(AGENT, false, |c| c.check_lock_unlock(None))
            .unwrap_err()
            .code(),
        Code::NotPermitted,
    );
    s.write(HUMAN, false, |c| c.check_lock_take(41, Some("host")))
        .unwrap();
    let original = check_lock(&s).unwrap();
    s.write(HUMAN, false, |c| c.check_lock_group(41, Some(51)))
        .unwrap();
    assert_eq!(
        s.write(HUMAN, false, |c| c.check_lock_unlock(Some(&original)))
            .unwrap_err()
            .code(),
        Code::InvalidState,
    );
    let holder = check_lock(&s).unwrap();
    assert_eq!(holder.3, Some(51));
    assert_eq!(
        s.read(None, |c: &Ctx<'_>| c.all_events()).unwrap(),
        [] as [trk_core::model::Event; 0]
    );
    assert_eq!(
        s.write(AGENT, false, |c| c.check_lock_unlock(Some(&holder)))
            .unwrap_err()
            .code(),
        Code::NotPermitted,
    );
    assert!(
        s.write(HUMAN, false, |c| c.check_lock_unlock(Some(&holder)))
            .unwrap()
    );
    assert!(check_lock(&s).is_none());
    let events = s.read(None, |c: &Ctx<'_>| c.all_events()).unwrap();
    assert_eq!(events[0].actor, HUMAN);
    assert_eq!(events[0].payload["queue_unlock"]["pgid"], 51);
}

fn collected_at(s: &Store, id: &str) -> Option<String> {
    s.conn()
        .query_row(
            "SELECT gc_collected_at FROM issue WHERE id = ?1",
            [id],
            |r| r.get(0),
        )
        .unwrap()
}

#[test]
fn gc_reservation_guards_only_its_target_and_completion_is_invalidated_by_reopen() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Collected");
    let other = create(&mut s, "Unrelated");
    s.write(HUMAN, false, |c| {
        c.close(&id, "done", None, false)?;
        c.close(&other, "done", None, false)?;
        c.check_lock_take(41, None)
    })
    .unwrap();
    let revision = s.read(None, |c| c.issue_revision(&id)).unwrap();
    assert!(
        !s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 42))
            .unwrap()
    );
    assert!(
        !s.write(HUMAN, false, |c| c.gc_reserve(&id, revision - 1, 41))
            .unwrap()
    );
    assert!(
        s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 41))
            .unwrap()
    );
    let error = s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    assert!(s.conn().execute(
        "UPDATE issue SET state = 'open', closed_at = NULL, close_reason = NULL WHERE id = ?1",
        [&id],
    ).is_err());
    s.write(HUMAN, false, |c| c.reopen(&other, None)).unwrap();
    assert!(
        !s.write(HUMAN, false, |c| c.gc_finish(&id, 42, true))
            .unwrap()
    );
    assert_eq!(collected_at(&s, &id), None);
    assert!(
        s.write(HUMAN, false, |c| c.gc_finish(&id, 41, false))
            .unwrap()
    );
    assert_eq!(collected_at(&s, &id), None);
    assert!(
        s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 41))
            .unwrap()
    );
    assert!(
        s.write(HUMAN, false, |c| c.gc_finish(&id, 41, true))
            .unwrap()
    );
    assert!(collected_at(&s, &id).is_some());
    assert!(
        s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 41))
            .unwrap()
    );
    assert_eq!(collected_at(&s, &id), None);
    assert!(
        s.write(HUMAN, false, |c| c.gc_finish(&id, 41, false))
            .unwrap()
    );
    assert_eq!(collected_at(&s, &id), None);
    assert!(
        s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 41))
            .unwrap()
    );
    assert!(
        s.write(HUMAN, false, |c| c.gc_finish(&id, 41, true))
            .unwrap()
    );
    s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
    assert_eq!(collected_at(&s, &id), None);
    s.write(HUMAN, false, |c| c.close(&id, "done", None, false))
        .unwrap();
    assert!(
        !s.write(HUMAN, false, |c| c.gc_reserve(&id, revision, 41))
            .unwrap()
    );
}

#[test]
fn gc_reservation_survives_restart_and_cascades_on_queue_recovery_and_release() {
    let (d, mut s) = setup();
    let id = create(&mut s, "Recoverable");
    s.write(HUMAN, false, |c| {
        c.close(&id, "done", None, false)?;
        c.check_lock_take(41, None)?;
        assert!(c.gc_reserve(&id, c.issue_revision(&id)?, 41)?);
        Ok(())
    })
    .unwrap();
    drop(s);
    let mut s = Store::open(&d.path().join("trk.db"), StoreOpts::default()).unwrap();
    assert_eq!(
        s.write(HUMAN, false, |c| c.reopen(&id, None))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    s.write(HUMAN, false, |c| c.check_lock_release(42)).unwrap();
    assert_eq!(
        s.write(HUMAN, false, |c| c.reopen(&id, None))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    s.write(HUMAN, false, |c| {
        c.check_lock_take(42, None)?;
        assert!(!c.gc_finish(&id, 41, true)?);
        assert!(c.gc_reserve(&id, c.issue_revision(&id)?, 42)?);
        c.check_lock_release(42)
    })
    .unwrap();
    assert_eq!(collected_at(&s, &id), None);
    s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
}

#[test]
fn blocks_edges_are_acyclic() {
    let (_d, mut s) = setup();
    let a = create(&mut s, "A");
    let b = create(&mut s, "B");
    let c3 = create(&mut s, "C");
    assert!(s.write(HUMAN, false, |c| c.dep_add(&a, &b)).unwrap());
    assert!(!s.write(HUMAN, false, |c| c.dep_add(&a, &b)).unwrap());
    s.write(HUMAN, false, |c| c.dep_add(&b, &c3)).unwrap();
    let e = s.write(HUMAN, false, |c| c.dep_add(&c3, &a)).unwrap_err();
    assert_eq!(e.code(), Code::Cycle);
    let e = s.write(HUMAN, false, |c| c.dep_add(&a, &a)).unwrap_err();
    assert_eq!(e.code(), Code::Cycle);
    assert_eq!(ids(&s, &format!("blocks={b}")), vec![a.clone()]);
    assert_eq!(ids(&s, &format!("blocked-by={b}")), vec![c3.clone()]);
    let details = s.read(None, |c| c.show(&b, With::parse("deps"))).unwrap();
    assert_eq!(details["deps"]["blocked_by"][0]["id"], a.as_str());
    assert_eq!(details["deps"]["blocks"][0]["id"], c3.as_str());
    s.write(HUMAN, false, |c| c.dep_rm(&a, &b)).unwrap();
    let e = s.write(HUMAN, false, |c| c.dep_rm(&a, &b)).unwrap_err();
    assert_eq!(e.code(), Code::NotFound);
    assert!(ids(&s, "ready").contains(&b));
}

#[test]
fn agents_create_issues_and_follow_ups_without_a_claim() {
    let (_d, mut s) = setup();
    let parent = create(&mut s, "Parent");
    let independent = s
        .write(AGENT, false, |c| c.create(new("Independent")))
        .unwrap();
    assert_eq!(
        s.read(None, |c| c.issue(&independent)).unwrap().created_by,
        AGENT
    );
    let follow = |blocks: bool| NewIssue {
        followup_of: Some(parent.clone()),
        blocks: if blocks { vec![parent.clone()] } else { vec![] },
        ..new("Follow-up")
    };
    let f = s.write(AGENT, false, |c| c.create(follow(false))).unwrap();
    assert_eq!(state(&s, &f), State::Open);
    let ev = s.read(None, |c| c.events(&f)).unwrap();
    assert_eq!(ev[0].payload["followup_of"], parent.as_str());
    let g = s.write(AGENT, false, |c| c.create(follow(true))).unwrap();
    assert_eq!(
        s.read(None, |c| c.blocked_by(&parent)).unwrap(),
        vec![g.clone()]
    );
}

#[test]
fn notes_search_and_amendments() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Leases for claims");
    let seq = s
        .write(HUMAN, false, |c| c.note(&id, "consider a heartbeat", None))
        .unwrap();
    s.write(HUMAN, false, |c| c.note(&id, "typo fixed", Some(seq)))
        .unwrap();
    assert_eq!(ids(&s, "text~heartbeat"), vec![id.clone()]);
    assert_eq!(ids(&s, "text~leases"), vec![id.clone()]);
    assert_eq!(ids(&s, "text~nothing"), [] as [std::string::String; 0]);
    let notes = s.read(None, |c| c.notes(&id)).unwrap();
    assert_eq!(notes.len(), 2);
    assert_eq!(notes[0]["body"], "consider a heartbeat");
    assert_eq!(notes[1]["amends"], seq);
    assert!(notes.iter().all(|note| note.get("to_agent").is_none()));
    // The event log is append-only.
    assert!(s.conn().execute("DELETE FROM event", []).is_err());
    assert!(s.conn().execute("DELETE FROM issue", []).is_err());
}

#[test]
fn counts_and_dry_run() {
    let (_d, mut s) = setup();
    let a = create(&mut s, "A");
    create(&mut s, "B");
    s.write(HUMAN, true, |c| c.close(&a, "done", None, false))
        .unwrap();
    assert_eq!(state(&s, &a), State::Open);
    s.write(HUMAN, false, |c| c.close(&a, "done", None, false))
        .unwrap();
    let n = s.read(None, |c: &Ctx<'_>| c.counts()).unwrap();
    assert_eq!(n["open"], 1);
    assert_eq!(n["closed"], 1);
}

#[test]
fn issue_types_must_be_known_when_set() {
    let (_dir, mut s) = setup();
    s.opts.known_types.push("investigation".into());
    for invalid in ["", " \n ", "reserch"] {
        let error = s
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    issue_type: Some(invalid.into()),
                    ..new("Invalid type")
                })
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        assert_eq!(
            error.to_json()["allowed"],
            serde_json::json!(s.opts.known_types)
        );
        let hint = error.hint().unwrap();
        assert!(hint.contains("trk fields") && hint.contains("--repo"));
    }
    let id = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                issue_type: Some(" review ".into()),
                ..new("Typed issue")
            })
        })
        .unwrap();
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().issue_type, "review");
    let changes = s
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    issue_type: Some("investigation".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    assert_eq!(changes["type"]["from"], "review");
    assert_eq!(changes["type"]["to"], "investigation");
    for invalid in ["", " \n ", "reserch"] {
        let error = s
            .write(HUMAN, false, |c| {
                c.edit(
                    &id,
                    Edit {
                        issue_type: Some(invalid.into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        assert_eq!(
            error.to_json()["allowed"],
            serde_json::json!(s.opts.known_types)
        );
        assert!(error.hint().unwrap().contains("trk fields"));
    }
    assert_eq!(
        s.read(None, |c| c.issue(&id)).unwrap().issue_type,
        "investigation"
    );
    let shown = s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["type"], "investigation");
    assert!(shown.get("agent").is_none());
    let serialized = serde_json::to_value(s.read(None, |c| c.issue(&id)).unwrap()).unwrap();
    assert_eq!(serialized["type"], "investigation");
    assert!(serialized.get("agent").is_none());
    // Removing a definition must not invalidate reads or unrelated edits.
    s.opts.known_types.retain(|name| name != "investigation");
    assert_eq!(ids(&s, "type=investigation"), std::slice::from_ref(&id));
    assert_eq!(
        s.read(None, |c| c.show(&id, With::default())).unwrap()["type"],
        "investigation"
    );
    s.write(HUMAN, false, |c| {
        c.edit(
            &id,
            Edit {
                title: Some("Still editable".into()),
                ..Default::default()
            },
        )
    })
    .unwrap();
    assert_eq!(
        s.read(None, |c| c.issue(&id)).unwrap().title,
        "Still editable"
    );
    let error = s
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    issue_type: Some("investigation".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidField);
    assert!(
        s.conn()
            .execute("UPDATE issue SET type = '' WHERE id = ?1", [&id])
            .is_err()
    );
}

#[test]
fn queries_and_sorts_use_type_not_issue_agent() {
    let (_dir, mut s) = setup();
    let default = create(&mut s, "Default");
    let custom = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                issue_type: Some("review".into()),
                ..new("Custom")
            })
        })
        .unwrap();
    assert_eq!(ids(&s, "type=change"), std::slice::from_ref(&default));
    assert_eq!(ids(&s, "type=review"), std::slice::from_ref(&custom));
    let sorted = s.read(None, |c| c.list("", Some("-type"), None)).unwrap();
    assert_eq!(sorted[0].id, custom);
    assert_eq!(sorted[1].id, default);
    assert_eq!(
        s.read(None, |c| c.list("agent=implementer", None, None))
            .unwrap_err()
            .code(),
        Code::BadQuery
    );
    assert!(trk_core::query::order_by(Some("agent")).is_err());
}

#[test]
fn dashboard_groups_issues_by_what_they_need() {
    use trk_core::dashboard::Group;
    let (_d, mut s) = setup();
    let ready = create(&mut s, "Ready");
    let blocked = create(&mut s, "Blocked");
    s.write(HUMAN, false, |c| c.dep_add(&ready, &blocked))
        .unwrap();
    let running = create(&mut s, "Running");
    claim(&mut s, AGENT, &running);
    let landing = create(&mut s, "Landing");
    claim(&mut s, AGENT, &landing);
    wait(&mut s, AGENT, &landing, Some("true"), Some("merge"));
    let decision = create(&mut s, "Decision");
    claim(&mut s, AGENT2, &decision);
    wait(&mut s, AGENT2, &decision, None, Some("pick one"));
    let bounced = create(&mut s, "Bounced");
    claim(&mut s, AGENT2, &bounced);
    wait(&mut s, AGENT2, &bounced, Some("false"), None);
    assert_eq!(
        record(
            &mut s,
            &bounced,
            &common::observation(GateOutcome::NeedsAttention, "boom")
        ),
        CheckResult::Failed
    );
    let done = create(&mut s, "Done");
    s.write(HUMAN, false, |c| c.close(&done, "done", None, false))
        .unwrap();

    let d = s
        .read(None, |c| c.dashboard(3, &|_, _, _| Some(true)))
        .unwrap();
    let group = |id: &str| d.issues.iter().find(|i| i.id == id).unwrap().group;
    assert_eq!(group(&ready), Group::Ready);
    assert_eq!(group(&blocked), Group::Blocked);
    assert_eq!(group(&running), Group::Running);
    assert_eq!(group(&landing), Group::Waiting);
    assert_eq!(group(&decision), Group::Attention);
    assert_eq!(group(&bounced), Group::Attention);
    assert!(d.issues.iter().all(|i| i.id != done));
    assert!(d.issues.is_sorted_by_key(|i| i.group));
    assert_eq!(
        (d.counts.attention, d.counts.running, d.counts.waiting),
        (2, 1, 1)
    );
    assert_eq!(
        (d.counts.ready, d.counts.blocked, d.counts.closed),
        (1, 1, 1)
    );
    assert_eq!(d.activity.len(), 3);
    assert!(d.activity[0].seq > d.activity[1].seq);

    let blocked_row = d.issues.iter().find(|i| i.id == blocked).unwrap();
    assert_eq!(blocked_row.blocked_by[0].id, ready);
    let landing_row = d.issues.iter().find(|i| i.id == landing).unwrap();
    let session = landing_row.session.as_ref().unwrap();
    assert!(!session.active && session.actor == AGENT);
    assert!(landing_row.waiting.as_ref().unwrap().due);
    let bounce = d.issues.iter().find(|i| i.id == bounced).unwrap();
    assert_eq!(bounce.group, Group::Attention);

    // Only a terminal known to be gone marks the session ended.
    let d = s
        .read(None, |c| c.dashboard(0, &|_, _, _| Some(false)))
        .unwrap();
    let r = d.issues.iter().find(|i| i.id == running).unwrap();
    assert_eq!(r.group, Group::Attention);
    assert_eq!(r.attention, ["session ended; reap to release"]);
    s.opts.now = Some(ts("2026-11-20T12:00:00Z"));
    let d = s
        .read(None, |c| c.dashboard(0, &|_, _, _| Some(true)))
        .unwrap();
    let r = d.issues.iter().find(|i| i.id == running).unwrap();
    assert_eq!(r.attention, ["lease expired"]);
    assert_eq!(state(&s, &running), State::Claimed);

    let detail = s.read(None, |c| c.dashboard_detail(&bounced)).unwrap();
    assert_eq!(detail.description, "why and what");
    assert!(!detail.notes.is_empty() && !detail.events.is_empty());
}

#[test]
fn dashboard_tracks_terminal_liveness_for_active_and_waiting_sessions() {
    use trk_core::dashboard::Group;

    let (_d, mut s) = setup();
    let active = create(&mut s, "Active");
    let waiting = create(&mut s, "Waiting");
    for id in [&active, &waiting] {
        s.write(AGENT, false, |c| {
            c.claim(
                id,
                ClaimOpts {
                    host: Some("session-host".into()),
                    terminal: Some("original-terminal".into()),
                    launcher: Some("pinned-profile".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    }
    wait(&mut s, AGENT, &waiting, Some("false"), None);

    for terminal_alive in [Some(true), Some(false), None] {
        let d = s
            .read(None, |c| {
                c.dashboard(0, &|launcher, host, terminal| {
                    assert_eq!(launcher, Some("pinned-profile"));
                    assert_eq!(host, Some("session-host"));
                    assert_eq!(terminal, Some("original-terminal"));
                    terminal_alive
                })
            })
            .unwrap();
        for issue in &d.issues {
            let session = issue.session.as_ref().unwrap();
            assert_eq!(session.alive, terminal_alive);
            let json = serde_json::to_value(session).unwrap();
            assert_eq!(json["alive"], serde_json::json!(terminal_alive));
            assert_eq!(json["launcher"], "pinned-profile");
        }
        let a = d.issues.iter().find(|i| i.id == active).unwrap();
        if terminal_alive == Some(false) {
            assert_eq!(a.group, Group::Attention);
            assert_eq!(a.attention, ["session ended; reap to release"]);
        } else {
            assert_eq!(a.group, Group::Running);
            assert_eq!(a.attention, [] as [std::string::String; 0]);
        }
        let w = d.issues.iter().find(|i| i.id == waiting).unwrap();
        assert_eq!(w.group, Group::Waiting);
        assert_eq!(w.attention, [] as [std::string::String; 0]);
        assert!(!w.session.as_ref().unwrap().active);
    }
    assert_eq!(state(&s, &active), State::Claimed);
    assert_eq!(state(&s, &waiting), State::Waiting);
}

#[test]
fn links_are_stored_shown_and_recorded_without_being_interpreted() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Ship it");
    let other = create(&mut s, "Unrelated");
    let pr = "https://example.com/org/repo/pull/12";
    let show = |s: &Store| s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert!(show(&s).get("links").is_none());

    claim(&mut s, AGENT, &id);
    assert!(
        s.write(AGENT, false, |c| c.link_add(&id, pr, Some(" PR #12 ")))
            .unwrap()
    );
    // The same link again changes nothing; a new label replaces the old one.
    assert!(
        !s.write(AGENT, false, |c| c.link_add(&id, pr, Some("PR #12")))
            .unwrap()
    );
    assert!(
        s.write(AGENT, false, |c| c.link_add(
            &id,
            pr,
            Some("PR #12 (draft)")
        ))
        .unwrap()
    );
    s.write(HUMAN, false, |c| {
        c.link_add(&id, "http://preview.example.com/", None)
    })
    .unwrap();
    assert_eq!(
        show(&s)["links"],
        serde_json::json!([
            {"url": pr, "label": "PR #12 (draft)"},
            {"url": "http://preview.example.com/"},
        ])
    );

    for bad in [
        "",
        "example.com/pull/12",
        "file:///etc/passwd",
        "https://",
        "https://a b",
    ] {
        let e = s
            .write(HUMAN, false, |c| c.link_add(&id, bad, None))
            .unwrap_err();
        assert_eq!(e.code(), Code::InvalidField, "{bad}");
    }
    let long = "x".repeat(41);
    for bad in [long.as_str(), "two\nlines"] {
        let e = s
            .write(HUMAN, false, |c| c.link_add(&id, pr, Some(bad)))
            .unwrap_err();
        assert_eq!(e.code(), Code::InvalidField, "{bad}");
    }
    // The same actor may collaborate on unrelated issues.
    assert!(
        s.write(AGENT, false, |c| c.link_add(&other, pr, None))
            .unwrap()
    );

    // Links outlive the claim: the waiting session keeps them and may add more.
    wait(&mut s, AGENT, &id, Some("true"), Some("merge"));
    s.write(AGENT, false, |c| {
        c.link_add(&id, "https://ci.example.com/runs/7", Some("CI"))
    })
    .unwrap();
    let d = s.read(None, |c| c.dashboard(0, &|_, _, _| None)).unwrap();
    let row = d.issues.iter().find(|i| i.id == id).unwrap();
    assert_eq!(
        row.links
            .iter()
            .map(trk_core::model::Link::text)
            .collect::<Vec<_>>(),
        ["PR #12 (draft)", "preview.example.com/", "CI"]
    );
    assert_eq!(
        d.issues.iter().find(|i| i.id == other).unwrap().links[0].url,
        pr
    );

    s.write(HUMAN, false, |c| {
        c.link_rm(&id, "http://preview.example.com/")
    })
    .unwrap();
    let e = s
        .write(HUMAN, false, |c| {
            c.link_rm(&id, "http://preview.example.com/")
        })
        .unwrap_err();
    assert_eq!(e.code(), Code::NotFound);
    assert_eq!(show(&s)["links"].as_array().unwrap().len(), 2);

    let changes: Vec<serde_json::Value> = s
        .read(None, |c| c.events(&id))
        .unwrap()
        .into_iter()
        .filter(|e| e.op == "set" && !e.payload["changes"]["link"].is_null())
        .map(|e| e.payload["changes"]["link"].clone())
        .collect();
    assert_eq!(changes.len(), 5);
    assert_eq!(
        changes[0],
        serde_json::json!({"from": null, "to": format!("PR #12 {pr}")})
    );
    assert_eq!(
        changes[4],
        serde_json::json!({"from": "http://preview.example.com/", "to": null})
    );
}

#[allow(
    clippy::expect_used,
    reason = "Routable claim fixtures require a local hostname"
)]
fn routable_claim(s: &mut Store, id: &str, actor: &str) {
    s.write(actor, false, |c| {
        c.claim(
            id,
            ClaimOpts {
                host: Some(trk_core::system::hostname().expect("local hostname").into()),
                terminal: Some("terminal".into()),
                launcher: Some("launcher".into()),
                ..Default::default()
            },
        )
    })
    .unwrap();
}

fn wait_for_pass_wake(s: &mut Store, id: &str, actor: &str) {
    s.write(actor, false, |c| {
        c.wait_gated(
            id,
            "run the post-merge deployment",
            common::gate("merge", OnPass::Wake),
        )
    })
    .unwrap();
}

#[test]
fn passing_wake_restores_metadata_without_spending_the_failure_budget() {
    let (d, mut s) = setup();
    let id = create(&mut s, "Deploy");
    let dependent = s
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                blocked_by: vec![id.clone()],
                ..new("After deployment")
            })
        })
        .unwrap();
    let original = s
        .write(AGENT, false, |c| {
            c.claim(
                &id,
                ClaimOpts {
                    worktree: Some("/tmp/deploy".into()),
                    host: Some(trk_core::system::hostname().expect("local hostname").into()),
                    agent: Some("implementer".into()),
                    terminal: Some("terminal".into()),
                    launcher: Some("launcher".into()),
                    on_behalf_of: Some(HUMAN.into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    // First spend a failure wake, then prove pass wakes ignore the exhausted cap.
    wait(&mut s, AGENT, &id, Some("merge"), None);
    let failed = s
        .write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::NeedsAttention, "conflict"),
                },
                Some(original.id),
            )
        })
        .unwrap();
    let CheckResult::Woken { claim: previous } = failed else {
        panic!("{failed:?}")
    };
    s.opts.max_wakes = 0;
    wait_for_pass_wake(&mut s, &id, AGENT);
    let revision = s.read(None, |c| c.issue_revision(&id)).unwrap();
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::Pending, "pending")
        ),
        CheckResult::Retry
    );
    let issue = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(issue.waiting_on_pass, OnPass::Wake);
    assert_eq!(s.read(None, |c| c.issue_revision(&id)).unwrap(), revision);
    let shown = s.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["waiting"]["on_pass"], "wake");
    let runs = serde_json::to_value(s.read(None, |c: &Ctx<'_>| c.runs()).unwrap()).unwrap();
    assert_eq!(runs[0]["waiting"]["on_pass"], "wake");
    let dashboard =
        serde_json::to_value(s.read(None, |c| c.dashboard(0, &|_, _, _| None)).unwrap()).unwrap();
    let row = dashboard["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == id)
        .unwrap();
    assert_eq!(row["waiting"]["on_pass"], "wake");
    s.opts.now = Some(ts("2026-11-20T11:00:00Z"));
    let result = s
        .write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::Satisfied, "merged"),
                },
                Some(previous),
            )
        })
        .unwrap();
    let CheckResult::PassWoken { claim: restored } = result else {
        panic!("{result:?}")
    };
    assert_eq!(result.as_str(), "pass_woken");
    assert_ne!(restored, previous);
    let active = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    assert_eq!(active.actor, original.actor);
    assert_eq!(active.on_behalf_of, original.on_behalf_of);
    assert_eq!(active.worktree, original.worktree);
    assert_eq!(active.host, original.host);
    assert_eq!(active.agent, original.agent);
    assert_eq!(active.terminal, original.terminal);
    assert_eq!(active.launcher, original.launcher);
    assert_eq!(active.lease_until.as_deref(), Some("2026-11-20T11:30:00Z"));
    let issue = s.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(issue.state, State::Claimed);
    assert_eq!(issue.wake_count, 1);
    assert_eq!(issue.waiting_on_pass, OnPass::Close);
    assert!(issue.waiting_reason.is_none());
    assert!(issue.next_check_at.is_none());
    assert!(ids(&s, "blocked").contains(&dependent));
    s.write(AGENT, false, |c| c.note(&id, "deploying now", None))
        .unwrap();
    // Reopening the database cannot reset the per-session pass marker.
    let opts = s.opts.clone();
    drop(s);
    let mut s = Store::open(&d.path().join("trk.db"), opts).unwrap();
    let error = s
        .write(AGENT, false, |c| {
            c.wait_gated(&id, "follow-up work", common::gate("merge", OnPass::Wake))
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    assert!(error.to_string().contains("already woke"));
    // A second ordinary checked wait closes; no pass-wake loop.
    wait(&mut s, AGENT, &id, Some("merge"), None);
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::Satisfied, "merged")
        ),
        CheckResult::Passed
    );
    assert!(ids(&s, "ready").contains(&dependent));
}

#[test]
fn replacing_a_gate_invalidates_its_exact_result() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    routable_claim(&mut s, &id, AGENT);
    let original = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait_for_pass_wake(&mut s, &id, AGENT);
    let result = s
        .write(HUMAN, false, |c| {
            let accepted = c.accepted_wait(&id)?.unwrap();
            c.record_gate_result(
                &id,
                &accepted.wait_id,
                "stale-attempt",
                &c.now.to_string(),
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::Satisfied, "merged"),
                },
            )
        })
        .unwrap()
        .unwrap();
    wait(&mut s, HUMAN, &id, Some("merge"), None);
    assert_eq!(
        s.write(HUMAN, false, |c| c.restore_gate_result(
            &id,
            &result.result_id,
            Some(original.id)
        ))
        .unwrap(),
        CheckResult::Skipped,
    );
    assert_eq!(state(&s, &id), State::Waiting);
    assert_eq!(
        record(
            &mut s,
            &id,
            &common::observation(GateOutcome::Satisfied, "merged")
        ),
        CheckResult::Passed
    );
}

#[test]
fn passing_wake_without_the_original_live_session_reopens_with_pending_work() {
    let (_d, mut s) = setup();
    for candidate in [None, Some(i64::MAX)] {
        let id = create(&mut s, "Work");
        routable_claim(&mut s, &id, AGENT);
        wait_for_pass_wake(&mut s, &id, AGENT);
        let result = s
            .write(HUMAN, false, |c| {
                common::record_evidence(
                    c,
                    &id,
                    GateEvidence::Observation {
                        observation: common::observation(GateOutcome::Satisfied, "merged"),
                    },
                    candidate,
                )
            })
            .unwrap();
        assert_eq!(result, CheckResult::PassReopened);
        assert_eq!(result.as_str(), "pass_reopened");
        assert_eq!(state(&s, &id), State::Open);
        assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
        let dashboard = s.read(None, |c| c.dashboard(0, &|_, _, _| None)).unwrap();
        let row = dashboard.issues.iter().find(|row| row.id == id).unwrap();
        assert!(
            row.attention
                .iter()
                .any(|reason| reason == "gate satisfied; follow-up pending")
        );
        let shown = s.read(None, |c| c.show(&id, With::default())).unwrap();
        assert_eq!(
            shown["gate_result"]["evidence"]["observation"]["outcome"],
            "satisfied"
        );
        assert_eq!(
            shown["gate_result"]["accepted"]["pending_work"],
            "run the post-merge deployment"
        );
    }
}

#[test]
fn pass_wake_delivery_failure_and_lease_expiry_retain_pending_reason() {
    let (_d, mut s) = setup();
    for expire in [false, true] {
        let id = create(&mut s, "Work");
        routable_claim(&mut s, &id, AGENT);
        let original = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
        wait_for_pass_wake(&mut s, &id, AGENT);
        let result = s
            .write(HUMAN, false, |c| {
                common::record_evidence(
                    c,
                    &id,
                    GateEvidence::Observation {
                        observation: common::observation(GateOutcome::Satisfied, "merged"),
                    },
                    Some(original.id),
                )
            })
            .unwrap();
        let CheckResult::PassWoken { claim } = result else {
            panic!("{result:?}")
        };
        assert!(
            !s.write(HUMAN, false, |c| c.check_wake_failed(&id, original.id))
                .unwrap()
        );
        if expire {
            s.opts.now = Some(s.now() + jiff::SignedDuration::from_hours(1));
            s.write(HUMAN, false, |_| Ok(())).unwrap();
        } else {
            assert!(
                s.write(HUMAN, false, |c| c.check_wake_failed(&id, claim))
                    .unwrap()
            );
        }
        assert_eq!(state(&s, &id), State::Open);
        assert!(s.read(None, |c| c.active_claim(&id)).unwrap().is_none());
        let notes = s.read(None, |c| c.notes(&id)).unwrap();
        let body = notes.last().unwrap()["body"].as_str().unwrap();
        assert!(body.contains("still pending"), "{body}");
        assert!(body.contains("post-merge deployment"), "{body}");
        assert!(body.contains("automatic continuation"), "{body}");
        assert!(!body.contains("resum"), "{body}");
        assert!(
            body.contains(if expire { "lease expired" } else { "delivery" }),
            "{body}"
        );
        assert!(
            !s.write(HUMAN, false, |c| c.check_wake_failed(&id, claim))
                .unwrap()
        );
    }
}

#[test]
fn failed_wake_handoff_uses_the_immediate_wait_result() {
    for prior_pass in [true, false] {
        for expire in [true, false] {
            for repeat in [false, true] {
                let (d, mut s) = setup();
                let id = create(&mut s, "Work");
                routable_claim(&mut s, &id, AGENT);
                if prior_pass {
                    wait_for_pass_wake(&mut s, &id, AGENT);
                    s.write(HUMAN, false, |c| {
                        common::record_evidence(
                            c,
                            &id,
                            GateEvidence::Observation {
                                observation: common::observation(
                                    GateOutcome::Satisfied,
                                    "A passed",
                                ),
                            },
                            Some(c.session_claim(&id)?.unwrap().id),
                        )
                    })
                    .unwrap();
                }
                let mut result_id = String::new();
                for attempt in 0..if repeat { 2 } else { 1 } {
                    wait(&mut s, AGENT, &id, Some("check-B"), Some("pending-B"));
                    let result = s
                        .write(HUMAN, false, |c| {
                            common::record_evidence(
                                c,
                                &id,
                                GateEvidence::Observation {
                                    observation: common::observation(
                                        GateOutcome::NeedsAttention,
                                        &format!("B evidence {attempt}"),
                                    ),
                                },
                                Some(c.session_claim(&id)?.unwrap().id),
                            )
                        })
                        .unwrap();
                    assert!(matches!(result, CheckResult::Woken { .. }));
                    result_id = s
                        .read(None, |c| c.issue_gate_result(&id))
                        .unwrap()
                        .unwrap()
                        .result_id;
                }
                let claim = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap().id;
                // Recovery must survive loss of the old process and its terminal.
                let opts = s.opts.clone();
                drop(s);
                let mut s = Store::open(&d.path().join("trk.db"), opts).unwrap();
                if expire {
                    s.opts.now = Some(ts("2026-11-20T10:31:00Z"));
                    s.write(HUMAN, false, |_| Ok(())).unwrap();
                } else {
                    assert!(
                        s.write(HUMAN, false, |c| c.check_wake_failed(&id, claim))
                            .unwrap()
                    );
                }
                assert_eq!(state(&s, &id), State::Open);
                let notes = s.read(None, |c| c.notes(&id)).unwrap();
                let body = notes.last().unwrap()["body"].as_str().unwrap();
                assert!(body.contains("pending-B"), "{body}");
                assert!(
                    body.contains(if repeat {
                        "B evidence 1"
                    } else {
                        "B evidence 0"
                    }),
                    "{body}"
                );
                assert!(body.contains("failed"), "{body}");
                assert!(body.contains("automatic wake"), "{body}");
                assert!(!body.contains("resum"), "{body}");
                assert!(
                    body.contains(if expire {
                        "lease expired"
                    } else {
                        "delivery failed"
                    }),
                    "{body}"
                );
                assert!(!body.contains("passed"), "{body}");
                assert!(!body.contains("merge"), "{body}");
                assert!(body.contains(&format!("trk run {id}")), "{body}");
                let events = s.read(None, |c| c.events(&id)).unwrap();
                let release = events.iter().rev().find(|e| e.op == "release").unwrap();
                assert_eq!(release.payload["restoration_cause"]["result_id"], result_id);
                assert_ne!(release.payload["passed"], true);
                assert_eq!(release.payload["restoration_cause"]["kind"], "gate_result");
                assert_eq!(
                    s.read(None, |c| c.issue(&id)).unwrap().wake_count,
                    if repeat { 2 } else { 1 }
                );
            }
        }
    }
}

#[test]
fn human_resume_has_its_own_handoff_without_resetting_the_pass_guard() {
    for delivery_failure in [false, true] {
        let (_d, mut s) = setup();
        let id = create(&mut s, "Work");
        routable_claim(&mut s, &id, AGENT);
        wait_for_pass_wake(&mut s, &id, AGENT);
        s.write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::Satisfied, "merged"),
                },
                Some(c.session_claim(&id)?.unwrap().id),
            )
        })
        .unwrap();
        wait(
            &mut s,
            AGENT,
            &id,
            Some("human-check"),
            Some("human pending work"),
        );
        let restored = s
            .write(HUMAN, false, |c| {
                c.resume(
                    &id,
                    c.session_claim(&id)?.unwrap().id,
                    c.issue_revision(&id)?,
                    "Inspect the new decision",
                    false,
                )
            })
            .unwrap();
        let error = s
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "follow-up work", common::gate("another", OnPass::Wake))
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidState);
        if delivery_failure {
            assert!(
                s.write(HUMAN, false, |c| c.resume_failed(
                    &id,
                    restored.id,
                    "send failed"
                ))
                .unwrap()
            );
        } else {
            s.opts.now = Some(ts("2026-11-20T10:31:00Z"));
            s.write(HUMAN, false, |_| Ok(())).unwrap();
        }
        assert_eq!(state(&s, &id), State::Open);
        let events = s.read(None, |c| c.events(&id)).unwrap();
        let release = events.iter().rev().find(|e| e.op == "release").unwrap();
        let cause = &release.payload["restoration_cause"];
        assert_eq!(cause["kind"], "human_resume");
        assert_eq!(cause["reason"], "human pending work");
        let note = events
            .iter()
            .filter(|e| e.op == "note")
            .find(|e| {
                e.payload["body"]
                    .as_str()
                    .unwrap()
                    .contains("Resume instructions:")
            })
            .unwrap();
        let body = note.payload["body"].as_str().unwrap();
        assert!(body.contains("Inspect the new decision"), "{body}");
        assert!(body.contains("human-authorized resumed session"), "{body}");
        assert!(!body.contains("automatic wake"), "{body}");
        assert!(!body.contains("automatic continuation"), "{body}");
        assert!(!body.contains("passed"), "{body}");
        assert!(!body.contains("merge"), "{body}");
        assert_eq!(s.read(None, |c| c.issue(&id)).unwrap().wake_count, 0);
    }
}

#[test]
fn pass_wake_marker_follows_restored_claim_lineage_but_not_fresh_claims() {
    let (_d, mut s) = setup();
    let id = create(&mut s, "Work");
    routable_claim(&mut s, &id, AGENT);
    let original = s.read(None, |c| c.active_claim(&id)).unwrap().unwrap();
    wait_for_pass_wake(&mut s, &id, AGENT);
    let result = s
        .write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::Satisfied, "merged"),
                },
                Some(original.id),
            )
        })
        .unwrap();
    let CheckResult::PassWoken { claim: restored } = result else {
        panic!("{result:?}")
    };
    wait(&mut s, AGENT, &id, Some("finish"), None);
    let result = s
        .write(HUMAN, false, |c| {
            common::record_evidence(
                c,
                &id,
                GateEvidence::Observation {
                    observation: common::observation(GateOutcome::NeedsAttention, "failed"),
                },
                Some(restored),
            )
        })
        .unwrap();
    assert!(matches!(result, CheckResult::Woken { .. }));
    assert_eq!(
        s.write(AGENT, false, |c| c.wait_gated(
            &id,
            "follow-up work",
            common::gate("merge", OnPass::Wake)
        ))
        .unwrap_err()
        .code(),
        Code::InvalidState
    );
    s.write(AGENT, false, |c| c.release_claim(&id, false, None))
        .unwrap();
    routable_claim(&mut s, &id, AGENT2);
    wait_for_pass_wake(&mut s, &id, AGENT2);
    assert_eq!(state(&s, &id), State::Waiting);
}

#[test]
fn wake_admission_rejects_missing_routes_without_releasing_claim() {
    for missing in [
        "terminal",
        "empty_terminal",
        "host",
        "nonlocal",
        "launcher",
        "send",
    ] {
        let (_dir, mut s) = setup();
        s.opts.routable_launchers = Some(vec!["launcher".into()]);
        let id = create(&mut s, "Route admission");
        let original = s
            .write(AGENT, false, |c| {
                c.claim(
                    &id,
                    ClaimOpts {
                        terminal: match missing {
                            "terminal" => None,
                            "empty_terminal" => Some("  ".into()),
                            _ => Some("terminal".into()),
                        },
                        host: match missing {
                            "host" => None,
                            "nonlocal" => Some("nonlocal.invalid".into()),
                            _ => Some(trk_core::system::hostname().expect("local hostname").into()),
                        },
                        launcher: match missing {
                            "launcher" => None,
                            "send" => Some("unconfigured".into()),
                            _ => Some("launcher".into()),
                        },
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let before = s.read(None, |c| c.issue(&id)).unwrap();
        let events = s.read(None, |c| c.events(&id)).unwrap();
        let error = s
            .write(AGENT, false, |c| {
                c.wait_gated(&id, "follow-up work", common::gate("ready", OnPass::Wake))
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField, "{missing}");
        assert_eq!(s.read(None, |c| c.issue(&id)).unwrap(), before);
        assert_eq!(s.read(None, |c| c.events(&id)).unwrap(), events);
        assert_eq!(
            s.read(None, |c| c.active_claim(&id)).unwrap().unwrap().id,
            original.id
        );
        // Headless close-on-pass waits remain valid.
        wait(&mut s, AGENT, &id, Some("exit 0"), None);
    }
}

#[test]
fn wake_admission_does_not_fall_back_to_an_older_bound_claim() {
    let (_dir, mut s) = setup();
    let id = create(&mut s, "Replacement route");
    routable_claim(&mut s, &id, AGENT);
    wait(&mut s, AGENT, &id, None, Some("human decision"));
    s.write(HUMAN, false, |c| c.reopen(&id, None)).unwrap();
    claim(&mut s, AGENT2, &id);
    wait(&mut s, AGENT2, &id, None, Some("new decision"));
    let before = s.read(None, |c| c.issue(&id)).unwrap();
    let events = s.read(None, |c| c.events(&id)).unwrap();
    let error = s
        .write(HUMAN, false, |c| {
            c.wait_gated(&id, "follow-up work", common::gate("ready", OnPass::Wake))
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidField);
    assert_eq!(s.read(None, |c| c.issue(&id)).unwrap(), before);
    assert_eq!(s.read(None, |c| c.events(&id)).unwrap(), events);
}
