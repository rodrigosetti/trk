#![allow(
    clippy::unwrap_used,
    reason = "Test helpers require successful fixture setup and inspection"
)]

mod common;

use serde_json::{Value, json};
use trk_core::model::{BlockerMode, OnPass};
use trk_core::ops::{ClaimOpts, Edit, NewIssue};
use trk_core::repository::Checkout;
use trk_core::view::With;
use trk_core::{Ctx, Store, StoreOpts};

const HUMAN: &str = "human:alice@example.com";

fn snapshot(store: &Store) -> Value {
    serde_json::to_value(
        store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap(),
    )
    .unwrap()
}

fn row<'a>(dashboard: &'a Value, id: &str) -> &'a Value {
    dashboard["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["id"] == id)
        .unwrap()
}

#[test]
fn expired_claim_attention_follows_effective_blocker_policy() {
    let dir = tempfile::tempdir().unwrap();
    let now: jiff::Timestamp = "2026-11-20T10:00:00Z".parse().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(now),
            ..Default::default()
        },
    )
    .unwrap();
    let (issue, unfinished, abandoned) = store
        .write("agent:omp:expiry-test", false, |c| {
            let create = |title: &str| {
                c.create(NewIssue {
                    title: title.into(),
                    blocker_mode: BlockerMode::Any,
                    ..Default::default()
                })
            };
            let issue = create("Expired claim")?;
            c.claim(&issue, ClaimOpts::default())?;
            Ok((issue, create("Unfinished")?, create("Abandoned")?))
        })
        .unwrap();
    let check = |store: &Store, blockers: &[&str], ready_count: u32| {
        let dashboard = snapshot(store);
        let expired = row(&dashboard, &issue);
        let blocked = !blockers.is_empty();
        assert_eq!(expired["state"], "open");
        assert_eq!(expired["session"], Value::Null);
        assert_eq!(
            expired["group"],
            if blocked { "blocked" } else { "attention" }
        );
        assert_eq!(
            expired["attention"],
            if blocked {
                json!([])
            } else {
                json!(["lease expired; claim ended"])
            }
        );
        assert_eq!(dashboard["counts"]["blocked"], u32::from(blocked));
        assert_eq!(dashboard["counts"]["attention"], u32::from(!blocked));
        assert_eq!(dashboard["counts"]["ready"], ready_count);
        let shown = store
            .read(None, |c| c.show(&issue, With::default()))
            .unwrap();
        let mut blockers = blockers.to_vec();
        blockers.sort_unstable();
        assert_eq!(shown["derived"]["blocked_by"], json!(blockers));
        assert_eq!(shown["derived"]["ready"], !blocked);
    };
    store.opts.now = Some(now + jiff::SignedDuration::from_hours(24));
    store
        .write(HUMAN, false, |c| {
            c.close(&abandoned, "abandoned", None, false)
        })
        .unwrap();
    check(&store, &[], 1);
    store
        .write(HUMAN, false, |c| {
            c.dep_add(&unfinished, &issue)?;
            c.dep_add(&abandoned, &issue)?;
            Ok(())
        })
        .unwrap();
    check(&store, &[&unfinished, &abandoned], 1);
    store
        .write(HUMAN, false, |c| c.close(&unfinished, "done", None, false))
        .unwrap();
    check(&store, &[], 0); // Any: one done is enough.
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &issue,
                Edit {
                    blocker_mode: Some(BlockerMode::All),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    check(&store, &[&abandoned], 0); // All: abandoned is still outstanding.
}

#[test]
fn dashboard_epic_membership_includes_closed_and_independent_issues() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let checkout = |name: &str| Checkout {
        primary_root: dir.path().join(name).display().to_string(),
        git_common_dir: dir.path().join(name).join(".git").display().to_string(),
        git_identity: format!("device:inode:{name}"),
    };
    let harbor = checkout("harbor");
    let inland = checkout("inland");
    store
        .write(HUMAN, false, |c| {
            for epic in ["shared", "closed-only", "independent"] {
                c.create_epic(epic, "")?;
            }
            for (id, repository, epic) in [
                ("00001", Some(harbor.clone()), Some("shared")),
                ("00002", Some(harbor.clone()), Some("shared")),
                ("00003", Some(harbor.clone()), Some("closed-only")),
                ("00004", None, Some("shared")),
                ("00005", None, Some("independent")),
                ("00006", Some(inland.clone()), None),
            ] {
                c.create(NewIssue {
                    id: Some(id.into()),
                    title: format!("Issue {id}"),
                    repository,
                    epic: epic.map(str::to_owned),
                    ..Default::default()
                })?;
            }
            c.close("00003", "done", None, false)?;
            Ok(())
        })
        .unwrap();
    let dashboard = snapshot(&store);
    let harbor_id = row(&dashboard, "00001")["repository"]["id"]
        .as_str()
        .unwrap();
    let inland_id = row(&dashboard, "00006")["repository"]["id"]
        .as_str()
        .unwrap();
    assert_eq!(
        dashboard["epic_totals"],
        json!({"shared": 3, "closed-only": 1, "independent": 1})
    );
    let scopes = &dashboard["epics_by_repository"];
    assert_eq!(scopes[harbor_id], json!(["closed-only", "shared"]));
    assert_eq!(scopes["none"], json!(["independent", "shared"]));
    assert_eq!(scopes.get(inland_id), None);
    assert!(
        !dashboard["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["id"] == "00003")
    );
}

#[test]
fn dashboard_repository_contract_and_reassociation_etag() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    // Neither checkout exists, and both have the same basename.
    let checkout = |clone: &str| Checkout {
        primary_root: dir.path().join(clone).join("api").display().to_string(),
        git_common_dir: dir
            .path()
            .join(clone)
            .join("api/.git")
            .display()
            .to_string(),
        git_identity: format!("device:inode:{clone}"),
    };
    let left = checkout("left");
    let right = checkout("right");
    store
        .write(HUMAN, false, |c| {
            for (id, repository) in [
                ("00001", None),
                ("00002", Some(left.clone())),
                ("00003", Some(right.clone())),
            ] {
                c.create(NewIssue {
                    id: Some(id.into()),
                    repository,
                    title: format!("Issue {id}"),
                    ..Default::default()
                })?;
            }
            Ok(())
        })
        .unwrap();
    let repo_id = |checkout: &Checkout| {
        store
            .read(None, |c| c.repository_id(checkout))
            .unwrap()
            .unwrap()
    };
    let left_id = repo_id(&left);
    let right_id = repo_id(&right);
    let unavailable = "2026-11-19T10:00:00Z";
    store
        .conn()
        .execute(
            "UPDATE repository SET label = 'Missing clone', unavailable_since = ?1 WHERE id = ?2",
            [unavailable, left_id.as_str()],
        )
        .unwrap();
    let before = snapshot(&store);
    assert_eq!(row(&before, "00001").get("repository"), Some(&Value::Null));
    assert_eq!(
        row(&before, "00002")["repository"],
        json!({
            "id": left_id,
            "primary_root": left.primary_root,
            "git_common_dir": left.git_common_dir,
            "git_identity": left.git_identity,
            "label": "Missing clone",
            "unavailable_since": unavailable,
        })
    );
    assert_eq!(
        row(&before, "00003")["repository"],
        json!({
            "id": right_id,
            "primary_root": right.primary_root,
            "git_common_dir": right.git_common_dir,
            "git_identity": right.git_identity,
            "label": null,
            "unavailable_since": null,
        })
    );

    store
        .write(HUMAN, false, |c| {
            c.edit(
                "00002",
                Edit {
                    repository: Some(Some(right)),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let after = snapshot(&store);
    assert_eq!(
        row(&after, "00002")["repository"],
        row(&before, "00003")["repository"]
    );
    assert_eq!(
        row(&after, "00002")["updated_at"],
        row(&before, "00002")["updated_at"]
    );
    assert_eq!(after["activity"], before["activity"]);
    assert_ne!(after["etag"], before["etag"]);
}

#[test]
fn dashboard_and_dependency_epics_preserve_default_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let mut ids = Vec::new();
    for (title, priority, time) in [
        ("Older", "P2", "2026-11-20T10:00:00Z"),
        ("Newer", "P2", "2026-11-20T11:00:00Z"),
        ("Urgent", "P1", "2026-11-20T12:00:00Z"),
        ("Blocked", "P0", "2026-11-20T13:00:00Z"),
    ] {
        store.opts.now = Some(time.parse().unwrap());
        ids.push(
            store
                .write(HUMAN, false, |c| {
                    c.create(NewIssue {
                        title: title.into(),
                        priority: Some(priority.into()),
                        ..Default::default()
                    })
                })
                .unwrap(),
        );
    }
    let (older, newer, urgent, blocked) = (&ids[0], &ids[1], &ids[2], &ids[3]);
    for source in [older, newer] {
        store
            .write(HUMAN, false, |c| c.dep_add(source, blocked))
            .unwrap();
    }
    let before = snapshot(&store);
    let ordered_ids = |dashboard: &Value| {
        dashboard["issues"]
            .as_array()
            .unwrap()
            .iter()
            .map(|issue| issue["id"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    assert_eq!(
        ordered_ids(&before),
        [urgent, older, newer, blocked].map(String::clone)
    );
    for name in ["alpha", "zulu"] {
        store
            .write(HUMAN, false, |c| c.create_epic(name, ""))
            .unwrap();
    }
    for (id, epic) in [(older, "zulu"), (blocked, "alpha")] {
        store
            .write(HUMAN, false, |c| {
                c.edit(
                    id,
                    Edit {
                        epic: Some(Some(epic.into())),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }
    let after = snapshot(&store);
    assert_eq!(ordered_ids(&after), ordered_ids(&before));
    for (id, epic) in [
        (older, json!("zulu")),
        (blocked, json!("alpha")),
        (newer, Value::Null),
        (urgent, Value::Null),
    ] {
        assert_eq!(row(&after, id).get("epic"), Some(&epic));
    }
    let blockers = row(&after, blocked)["blocked_by"].as_array().unwrap();
    for (id, epic) in [(older, json!("zulu")), (newer, Value::Null)] {
        let edge = blockers.iter().find(|edge| edge["id"] == *id).unwrap();
        assert_eq!(edge.get("epic"), Some(&epic));
    }
    for id in [older, newer] {
        assert_eq!(row(&after, id)["blocks"][0]["epic"], "alpha");
    }

    // The same endpoints must serialize consistently in the full issue view.
    for id in [older, newer, blocked] {
        let shown = store
            .read(None, |c| c.show(id, With::parse("deps")))
            .unwrap();
        for direction in ["blocked_by", "blocks"] {
            assert_eq!(shown["deps"][direction], row(&after, id)[direction]);
        }
    }

    // Removing the destination epic must expose an explicit null on outgoing edges.
    store
        .write(HUMAN, false, |c| {
            c.edit(
                blocked,
                Edit {
                    epic: Some(None),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let cleared = snapshot(&store);
    for id in [older, newer] {
        assert_eq!(
            row(&cleared, id)["blocks"][0].get("epic"),
            Some(&Value::Null)
        );
        let shown = store
            .read(None, |c| c.show(id, With::parse("deps")))
            .unwrap();
        assert_eq!(shown["deps"]["blocks"][0].get("epic"), Some(&Value::Null));
    }
}

#[test]
fn check_run_json_survives_reopen_and_bounds_retained_output() {
    use trk_core::ops::{CHECK_OUTPUT_TAIL, CheckResult, CheckRun};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trk.db");
    let opts = StoreOpts {
        now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
        ..Default::default()
    };
    let mut store = Store::install(&path, opts.clone()).unwrap();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "check history".into(),
                ..Default::default()
            })
        })
        .unwrap();
    for (result, expected) in [
        (CheckResult::Passed, "passed"),
        (CheckResult::Retry, "retry"),
        (CheckResult::Woken { claim: 1 }, "woken"),
        (CheckResult::Failed, "failed"),
        (CheckResult::Skipped, "skipped"),
        (CheckResult::PassWoken { claim: 2 }, "woken"),
        (CheckResult::PassReopened, "passed"),
    ] {
        store
            .write(HUMAN, false, |c| {
                c.check_run_record(
                    &id,
                    result,
                    &CheckRun {
                        exit: Some(0),
                        timed_out: false,
                        output: "stdout\nstderr\n".into(),
                    },
                    123,
                    None,
                )
            })
            .unwrap();
        let recent = &snapshot(&store)["condition_runs"][0];
        assert_eq!(recent["issue_id"], id);
        assert_eq!(recent["result"], expected);
        assert_eq!(recent["at"], "2026-11-20T10:00:00Z");
        assert_eq!(recent["duration_ms"], 123);
        assert_eq!(recent["exit"], 0);
        assert_eq!(recent["timed_out"], false);
        assert_eq!(recent["output"], "stdout\nstderr\n");
        assert_eq!(recent["output_truncated"], false);
    }
    let output = format!("{}tail", "λ".repeat(CHECK_OUTPUT_TAIL));
    for n in 0..105 {
        store
            .write(HUMAN, false, |c| {
                c.check_run_record(
                    &id,
                    CheckResult::Retry,
                    &CheckRun {
                        exit: Some(75),
                        timed_out: false,
                        output: output.clone(),
                    },
                    n,
                    None,
                )
            })
            .unwrap();
    }
    drop(store);
    let store = Store::open(&path, opts).unwrap();
    let dashboard = snapshot(&store);
    let runs = dashboard["condition_runs"].as_array().unwrap();
    assert_eq!(runs.len(), 100);
    assert_eq!(runs[0]["duration_ms"], 104);
    assert_eq!(runs[99]["duration_ms"], 5);
    assert!(
        runs.windows(2)
            .all(|w| w[0]["seq"].as_i64() > w[1]["seq"].as_i64())
    );
    let text = runs[0]["output"].as_str().unwrap();
    assert!(text.len() <= CHECK_OUTPUT_TAIL);
    assert!(text.ends_with("λtail"));
    assert_eq!(runs[0]["output_truncated"], true);
    assert_eq!(
        store
            .conn()
            .query_row("SELECT count(*) FROM check_run", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        100,
    );
}

#[test]
fn check_watch_is_visible_while_idle_and_uses_physical_time() {
    let dir = tempfile::tempdir().unwrap();
    let fixed: jiff::Timestamp = "2000-01-01T00:00:00Z".parse().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(fixed),
            ..Default::default()
        },
    )
    .unwrap();
    let before = jiff::Timestamp::now();
    let pid = i64::from(std::process::id());
    store
        .write(HUMAN, false, |c| c.check_watch_register(pid, None))
        .unwrap();
    let after = jiff::Timestamp::now();
    let dashboard = snapshot(&store);
    let runner = &dashboard["queue_runner"];
    assert_eq!(runner["pid"], pid);
    assert_eq!(runner["host"], Value::Null);
    assert_eq!(runner["busy"], false);
    assert_eq!(runner["started_at"], runner["heartbeat_at"]);
    let started: jiff::Timestamp = runner["started_at"].as_str().unwrap().parse().unwrap();
    assert!(before <= started && started <= after);
    assert_eq!(
        dashboard["generated_at"]
            .as_str()
            .unwrap()
            .parse::<jiff::Timestamp>()
            .unwrap(),
        fixed
    );

    // A one-shot queue owner makes the watcher busy, without becoming a watcher.
    store
        .write(HUMAN, false, |c| c.check_lock_take(pid + 1, None))
        .unwrap();
    assert_eq!(snapshot(&store)["queue_runner"]["busy"], true);
    store
        .write(HUMAN, false, |c| c.check_watch_release(pid, None))
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    assert!(
        store
            .read(None, |c: &Ctx<'_>| c.check_lock())
            .unwrap()
            .is_some()
    );
}

#[test]
fn expired_watchers_are_filtered_without_mutating_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    store
        .write(HUMAN, false, |c| c.check_watch_register(41, None))
        .unwrap();
    let expired = (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(31)).to_string();
    store
        .conn()
        .execute("UPDATE check_watch SET heartbeat_at = ?1", [&expired])
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    assert_eq!(
        store
            .conn()
            .query_row("SELECT count(*) FROM check_watch", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    // A second startup must not erase an expired watcher's ability to resume.
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(42, None)?;
            c.check_watch_release(42, None)
        })
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());

    // Heartbeats must not use a far-future issue/test clock either.
    store.opts.now = Some("2099-01-01T00:00:00Z".parse().unwrap());
    let before = jiff::Timestamp::now();
    store
        .write(HUMAN, false, |c| c.check_watch_heartbeat(41, None))
        .unwrap();
    let dashboard = snapshot(&store);
    let heartbeat = dashboard["queue_runner"]["heartbeat_at"]
        .as_str()
        .unwrap()
        .parse::<jiff::Timestamp>()
        .unwrap();
    assert!(before <= heartbeat && heartbeat <= jiff::Timestamp::now());
}

#[test]
fn fresh_remote_and_unknown_host_watchers_do_not_probe_local_pids() {
    for host in [None, Some("watch.remote.invalid")] {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        // A reaped local PID cannot rule out a process on a different/unknown host.
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = i64::from(child.id());
        child.wait().unwrap();
        store
            .write(HUMAN, false, |c| c.check_watch_register(pid, host))
            .unwrap();
        assert_eq!(snapshot(&store)["queue_runner"]["pid"], pid);
    }
}

#[test]
fn fresh_known_local_watchers_reject_dead_and_reused_pids() {
    let Some(host) = trk_core::system::hostname() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let mut child = std::process::Command::new("/bin/sh")
        .args(["-c", "exit 0"])
        .spawn()
        .unwrap();
    let pid = i64::from(child.id());
    child.wait().unwrap();
    store
        .write(HUMAN, false, |c| c.check_watch_register(pid, Some(host)))
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    store
        .conn()
        .execute(
            "UPDATE check_watch SET pid = ?1, started_at = '1970-01-01T00:00:00Z'",
            [i64::from(std::process::id())],
        )
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
}

#[test]
fn multiple_watchers_prefer_queue_owner_then_oldest_with_stable_ties() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let now = jiff::Timestamp::now().to_string();
    for (pid, host, started) in [
        (42, "", "2020-01-01T00:00:00Z"),
        (41, "", "2020-01-01T00:00:00Z"),
        (43, "watch.remote.invalid", "2021-01-01T00:00:00Z"),
    ] {
        store.conn().execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at) VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![pid, host, started, now],
        ).unwrap();
    }
    assert_eq!(snapshot(&store)["queue_runner"]["pid"], 41);
    store
        .write(HUMAN, false, |c| {
            c.check_lock_take(43, Some("watch.remote.invalid"))
        })
        .unwrap();
    let dashboard = snapshot(&store);
    assert_eq!(dashboard["queue_runner"]["pid"], 43);
    // Holding the queue is busy even before a subprocess group exists.
    assert_eq!(dashboard["queue_runner"]["busy"], true);
    store
        .write(HUMAN, false, |c| c.check_lock_take(43, None))
        .unwrap();
    // A PID match on a different host does not identify the owning watcher.
    assert_eq!(snapshot(&store)["queue_runner"]["pid"], 41);
    store
        .write(HUMAN, false, |c| c.check_lock_release(43))
        .unwrap();
    assert_eq!(snapshot(&store)["queue_runner"]["busy"], false);
}

const SCHEDULE_NOW: &str = "2026-11-20T10:00:00Z";

fn waiting_issue(store: &mut Store, id: &str, priority: &str, due: Option<&str>, gated: bool) {
    store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                id: Some(id.into()),
                title: id.into(),
                priority: Some(priority.into()),
                ..Default::default()
            })?;
            c.claim(id, ClaimOpts::default())?;
            if gated {
                let mut gate = common::gate("review-ready", OnPass::Close);
                gate.obligations["requirements"] =
                    json!({"locks":[],"locks_defaulted":false,"pool":null});
                gate.schedule.next_check_at = due.unwrap_or(SCHEDULE_NOW).into();
                c.wait_gated(id, "waiting", gate)
            } else {
                c.wait(
                    id,
                    trk_core::ops::WaitOpts {
                        reason: Some("waiting".into()),
                        ..Default::default()
                    },
                )
            }
        })
        .unwrap();
}

fn record_duration(store: &mut Store, id: &str, duration_ms: u64) {
    store
        .write(HUMAN, false, |c| {
            c.check_run_record(
                id,
                trk_core::ops::CheckResult::Retry,
                &trk_core::ops::CheckRun {
                    exit: Some(75),
                    timed_out: false,
                    output: String::new(),
                },
                duration_ms,
                None,
            )
        })
        .unwrap();
}

#[test]
fn waiting_without_runner_has_stalled_and_scheduled_phases_but_no_etas() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    waiting_issue(&mut store, "0dve0", "P1", None, true);
    waiting_issue(
        &mut store,
        "1ater",
        "P0",
        Some("2026-11-20T11:00:00Z"),
        true,
    );
    waiting_issue(&mut store, "hvman", "P0", None, false);
    record_duration(&mut store, "0dve0", 100);
    record_duration(&mut store, "0dve0", 300);
    let dashboard = snapshot(&store);
    assert!(dashboard["queue_runner"].is_null());
    let due = &row(&dashboard, "0dve0")["waiting"];
    assert_eq!(due["phase"], "stalled");
    assert_eq!(due["due"], true);
    assert_eq!(due["estimated_duration_ms"], 200);
    let later = &row(&dashboard, "1ater")["waiting"];
    assert_eq!(later["phase"], "scheduled");
    assert_eq!(later["due"], false);
    assert_eq!(later["estimated_duration_ms"], 30000);
    for id in ["0dve0", "1ater", "hvman"] {
        let waiting = &row(&dashboard, id)["waiting"];
        for field in ["eta_at", "queue_position", "started_at"] {
            if id == "hvman" {
                assert!(waiting.get(field).is_none());
            } else {
                assert_eq!(waiting.get(field), Some(&Value::Null));
            }
        }
        let shown = store.read(None, |c| c.show(id, With::default())).unwrap();
        assert_eq!(shown["waiting"], *waiting);
    }
    let human = &row(&dashboard, "hvman")["waiting"];
    assert_eq!(human["kind"], "manual");
    for field in ["due", "phase", "estimated_duration_ms"] {
        assert!(human.get(field).is_none());
    }
}

#[test]
fn overdue_checks_without_runner_raise_attention_after_sixty_seconds() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    for (id, due, check) in [
        ("0verdve", Some("2026-11-20T09:58:59Z"), true),
        ("b0vndary", Some("2026-11-20T09:59:00Z"), true),
        ("recent", Some("2026-11-20T09:59:01Z"), true),
        ("fvtvre", Some("2026-11-20T10:00:01Z"), true),
        ("ready", None, true),
        ("hvman", None, false),
    ] {
        waiting_issue(&mut store, id, "P1", due, check);
    }
    store
        .write(HUMAN, false, |c| c.dep_add("ready", "hvman"))
        .unwrap();
    let dashboard = snapshot(&store);
    let overdue = row(&dashboard, "0verdve");
    assert_eq!(overdue["group"], "attention");
    assert_eq!(
        overdue["attention"],
        json!(["condition overdue: due for 61s; no live runner"])
    );
    assert_eq!(overdue["waiting"]["phase"], "stalled");
    assert_eq!(dashboard["counts"]["attention"], 2); // Overdue + human decision.
    for id in ["b0vndary", "recent", "fvtvre", "ready"] {
        assert_eq!(row(&dashboard, id)["group"], "waiting");
        assert_eq!(row(&dashboard, id)["attention"], json!([]));
    }
    assert_eq!(
        row(&dashboard, "hvman")["attention"],
        json!(["waiting for your decision"])
    );
}

#[test]
fn overdue_checks_ignored_by_idle_runner_use_twice_its_pause() {
    for pause in [5, 30, 120] {
        let dir = tempfile::tempdir().unwrap();
        let now: jiff::Timestamp = SCHEDULE_NOW.parse().unwrap();
        let mut store = Store::install(
            &dir.path().join("trk.db"),
            StoreOpts {
                now: Some(now),
                ..Default::default()
            },
        )
        .unwrap();
        for (id, seconds) in [("b0vndary", 2 * pause), ("0verdve", 2 * pause + 1)] {
            let due = (now - jiff::SignedDuration::from_secs(seconds)).to_string();
            waiting_issue(&mut store, id, "P1", Some(&due), true);
        }
        store
            .write(HUMAN, false, |c| {
                c.check_watch_register(42, Some("watch.remote.invalid"))?;
                c.check_watch_pause(42, Some("watch.remote.invalid"), pause)
            })
            .unwrap();
        // Finishing empty passes must not reset how long a condition was ignored.
        store
            .conn()
            .execute(
                "UPDATE check_watch SET last_pass_started_at = '2026-11-20T09:59:59Z',
                 last_pass_finished_at = ?1",
                [SCHEDULE_NOW],
            )
            .unwrap();
        let dashboard = snapshot(&store);
        assert_eq!(dashboard["queue_runner"]["busy"], false);
        assert_eq!(row(&dashboard, "b0vndary")["group"], "waiting");
        let overdue = row(&dashboard, "0verdve");
        assert_eq!(overdue["group"], "attention");
        assert_eq!(overdue["waiting"]["phase"], "queued");
        assert_eq!(
            overdue["attention"],
            json!([format!(
                "condition overdue: due for {}s; runner is idle",
                2 * pause + 1
            )])
        );
        assert_eq!(dashboard["counts"]["attention"], 1);
    }
}

#[test]
fn concurrent_gates_do_not_hide_other_overdue_waits() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    for id in ["cvrrent", "sec0nd", "qveved", "fence", "resvme"] {
        waiting_issue(&mut store, id, "P1", Some("2026-11-20T09:00:00Z"), true);
    }
    let pid = i64::from(std::process::id());
    let host = trk_core::system::hostname().unwrap();
    let birth = trk_core::system::process_identity(pid).unwrap().birth;
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(pid, Some(host))?;
            c.check_watch_pause(pid, Some(host), 5)?;
            c.check_lock_take(pid, Some(host))?;
            // Exercise a snapshot of concurrent reservations, including a
            // publication fence and an unrelated non-gate owner.
            for (id, kind, phase) in [
                ("sec0nd", "gate", "running"),
                ("cvrrent", "gate", "reserved"),
                ("fence", "gate", "reconcile"),
                ("resvme", "resume", "reserved"),
            ] {
                let accepted = c.accepted_wait(id)?.unwrap();
                let owner = json!({
                    "kind": kind, "pid": pid, "host": host, "birth": birth,
                    "started_at": jiff::Timestamp::now().to_string(),
                    "wait_id": accepted.wait_id, "revision": accepted.revision,
                    "resources": [format!("issue:{id}")], "landing": id == "fence"
                });
                c.conn.execute(
                    "INSERT INTO queue_execution(execution_id, issue_id, owner, phase)
                     VALUES (?1, ?1, ?2, ?3)",
                    rusqlite::params![id, owner.to_string(), phase],
                )?;
            }
            Ok(())
        })
        .unwrap();
    let dashboard = snapshot(&store);
    let running = dashboard["queue_runner"]["running"].as_array().unwrap();
    assert_eq!(running.len(), 2);
    for (check, id) in running.iter().zip(["sec0nd", "cvrrent"]) {
        assert_eq!(check["issue_id"], id);
        let issue = row(&dashboard, id);
        assert_eq!(issue["waiting"]["phase"], "running");
        assert_eq!(issue["waiting"]["wait_id"], check["wait_id"]);
        assert_eq!(issue["waiting"]["started_at"], check["started_at"]);
        assert_eq!(issue["attention"], json!([]));
    }
    assert_eq!(dashboard["counts"]["attention"], 2);
    assert_eq!(
        row(&dashboard, "qveved")["attention"],
        json!(["condition overdue: due for 3600s; still queued"])
    );
    assert!(
        row(&dashboard, "fence")["attention"][0]
            .as_str()
            .unwrap()
            .contains("recovery")
    );
    assert_eq!(row(&dashboard, "resvme")["attention"], json!([]));
    assert_eq!(
        row(&dashboard, "resvme")["waiting"]["admission"]["blockers"][0]["kind"],
        "lock"
    );
    // An earlier delivery cannot mask another lifecycle of the same issue.
    store
        .write(HUMAN, false, |c| {
            c.conn.execute(
                "UPDATE queue_execution SET owner = json_set(owner, '$.wait_id', 'earlier')
                 WHERE issue_id = 'sec0nd'",
                [],
            )?;
            Ok(())
        })
        .unwrap();
    let changed = snapshot(&store);
    assert_ne!(dashboard["etag"], changed["etag"]);
    assert_eq!(row(&changed, "sec0nd")["waiting"]["phase"], "queued");
    assert_eq!(
        row(&changed, "sec0nd")["waiting"]["admission"]["blockers"][0]["holders"],
        json!(["sec0nd"])
    );
}

#[test]
fn legacy_lock_preserves_start_and_medians_without_predicting_admissions() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    for (id, priority, due) in [
        ("cvrrent", "P3", "2026-11-20T12:00:00Z"),
        ("0000z", "P0", "2026-11-20T09:59:00Z"),
        ("0000b", "P1", "2026-11-20T09:59:00Z"),
        ("0000a", "P1", "2026-11-20T09:59:00Z"),
        ("fvtvre", "P0", "2026-11-20T10:00:01Z"),
        ("ear1y", "P3", "2026-11-20T10:03:00Z"),
        ("1ate0", "P0", "2026-11-20T11:00:00Z"),
    ] {
        waiting_issue(&mut store, id, priority, Some(due), true);
    }
    record_duration(&mut store, "cvrrent", 60_000);
    for ms in [5000, 15_000] {
        record_duration(&mut store, "0000a", ms);
    }
    for ms in [50_000, 10_000, 30_000] {
        record_duration(&mut store, "0000b", ms);
    }
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(42, Some("watch.remote.invalid"))?;
            c.check_watch_pause(42, Some("watch.remote.invalid"), 20)?;
            c.check_lock_take(42, Some("watch.remote.invalid"))?;
            c.check_lock_current(42, Some("watch.remote.invalid"), Some("cvrrent"), 120)
        })
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE check_lock SET current_started_at = '2026-11-20T09:59:50Z'",
            [],
        )
        .unwrap();
    let dashboard = snapshot(&store);
    let runner = &dashboard["queue_runner"];
    assert_eq!(
        runner["running"],
        json!([{"issue_id":"cvrrent", "wait_id":null, "started_at":"2026-11-20T09:59:50Z"}])
    );
    assert_eq!(runner["pause_seconds"], 20);
    let current = &row(&dashboard, "cvrrent")["waiting"];
    assert_eq!(current["phase"], "running");
    assert_eq!(current["due"], false);
    assert_eq!(current["started_at"], "2026-11-20T09:59:50Z");
    assert_eq!(current["eta_at"], current["started_at"]);
    assert!(current["queue_position"].is_null());
    for (id, duration) in [("0000z", 30_000), ("0000a", 10_000), ("0000b", 30_000)] {
        let waiting = &row(&dashboard, id)["waiting"];
        assert_eq!(waiting["phase"], "queued");
        assert!(waiting["queue_position"].is_null());
        assert!(waiting["eta_at"].is_null());
        assert_eq!(waiting["estimated_duration_ms"], duration);
        assert!(waiting["started_at"].is_null());
    }
    for id in ["fvtvre", "ear1y", "1ate0"] {
        let waiting = &row(&dashboard, id)["waiting"];
        assert_eq!(waiting["phase"], "scheduled");
        assert!(waiting["eta_at"].is_null());
        assert!(waiting["queue_position"].is_null());
    }
    let listed = store
        .read(None, |c| c.list("id=0000b", None, None))
        .unwrap();
    assert_eq!(
        serde_json::to_value(&listed[0]).unwrap()["waiting"],
        row(&dashboard, "0000b")["waiting"]
    );
}

#[test]
fn idle_runner_announces_poll_time_without_serial_positions_or_etas() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    for (id, priority, due) in [
        ("0000c", "P1", Some("2026-11-20T09:58:00Z")),
        ("0000b", "P1", Some("2026-11-20T09:58:00Z")),
        ("0000a", "P1", Some("2026-11-20T09:57:00Z")),
        ("0000z", "P0", Some("2026-11-20T09:59:00Z")),
        ("fvtvre", "P0", Some("2026-11-20T10:00:10Z")),
    ] {
        waiting_issue(&mut store, id, priority, due, true);
    }
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(42, Some("watch.remote.invalid"))
        })
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE check_watch SET pause_seconds = 30,
         last_pass_started_at = '2026-11-20T09:59:00Z',
         last_pass_finished_at = '2026-11-20T10:00:00Z',
         next_pass_at = '2026-11-20T10:00:20Z'",
            [],
        )
        .unwrap();
    let dashboard = snapshot(&store);
    for id in ["0000z", "0000a", "0000b", "0000c"] {
        let wait = &row(&dashboard, id)["waiting"];
        assert_eq!(wait["phase"], "queued");
        assert!(wait["queue_position"].is_null());
        assert!(wait["eta_at"].is_null());
    }
    let future = &row(&dashboard, "fvtvre")["waiting"];
    assert_eq!(future["phase"], "scheduled");
    assert!(future["eta_at"].is_null());
    assert_eq!(
        dashboard["queue_runner"]["last_pass_started_at"],
        "2026-11-20T09:59:00Z"
    );
    assert_eq!(
        dashboard["queue_runner"]["last_pass_finished_at"],
        SCHEDULE_NOW
    );
    assert_eq!(
        dashboard["queue_runner"]["next_pass_at"],
        "2026-11-20T10:00:20Z"
    );
}

#[test]
fn only_live_queue_owners_can_report_a_current_check() {
    let Some(host) = trk_core::system::hostname() else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some(SCHEDULE_NOW.parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    waiting_issue(&mut store, "cvrrent", "P1", None, true);
    let pid = i64::from(std::process::id());
    store
        .write(HUMAN, false, |c| {
            c.check_lock_take(pid, Some(host))?;
            c.check_lock_current(pid, Some(host), Some("cvrrent"), 60)
        })
        .unwrap();
    let dashboard = snapshot(&store);
    assert_eq!(dashboard["queue_runner"]["pid"], pid);
    assert_eq!(
        dashboard["queue_runner"]["running"][0]["issue_id"],
        "cvrrent"
    );
    assert_eq!(row(&dashboard, "cvrrent")["waiting"]["phase"], "running");
    for field in [
        "pause_seconds",
        "last_pass_started_at",
        "last_pass_finished_at",
        "next_pass_at",
    ] {
        assert_eq!(dashboard["queue_runner"].get(field), Some(&Value::Null));
    }
    // The same PID with an older lock is not proof that its process still owns it.
    store
        .conn()
        .execute(
            "UPDATE check_lock SET started_at = '1970-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    assert_eq!(
        row(&snapshot(&store), "cvrrent")["waiting"]["phase"],
        "stalled"
    );
    // A fresh watcher with the same PID cannot legitimize a reused lock.
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(pid, Some(host))?;
            c.check_lock_current(pid, Some(host), Some("cvrrent"), 60)
        })
        .unwrap();
    let dashboard = snapshot(&store);
    assert_eq!(dashboard["queue_runner"]["running"], json!([]));
    assert_eq!(row(&dashboard, "cvrrent")["waiting"]["phase"], "queued");
    store
        .write(HUMAN, false, |c| c.check_watch_release(pid, Some(host)))
        .unwrap();
    store
        .write(HUMAN, false, |c| {
            c.check_lock_take(pid, Some("watch.remote.invalid"))?;
            c.check_lock_current(pid, Some("watch.remote.invalid"), Some("cvrrent"), 60)
        })
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(pid, Some("watch.remote.invalid"))?;
            c.check_lock_current(pid, Some("watch.remote.invalid"), Some("cvrrent"), 60)
        })
        .unwrap();
    assert_eq!(
        row(&snapshot(&store), "cvrrent")["waiting"]["phase"],
        "running"
    );
    let expired = (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(31)).to_string();
    store
        .conn()
        .execute("UPDATE check_watch SET heartbeat_at = ?1", [&expired])
        .unwrap();
    assert!(snapshot(&store)["queue_runner"].is_null());
    assert_eq!(
        row(&snapshot(&store), "cvrrent")["waiting"]["phase"],
        "stalled"
    );
    store
        .write(HUMAN, false, |c| {
            c.check_watch_heartbeat(pid, Some("watch.remote.invalid"))?;
            c.check_lock_release(pid)
        })
        .unwrap();
    // A fresh but non-owning watcher's old current fields are not authoritative.
    let dashboard = snapshot(&store);
    assert_eq!(dashboard["queue_runner"]["running"], json!([]));
    assert_eq!(row(&dashboard, "cvrrent")["waiting"]["phase"], "queued");
}

#[test]
fn subsecond_snapshots_agree_with_queue_eligibility() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-11-20T10:00:00.750Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    waiting_issue(
        &mut store,
        "r0vnded",
        "P1",
        Some("2026-11-20T10:00:01Z"),
        true,
    );
    let queue = store.read(None, |c| c.check_queue(false)).unwrap();
    assert_eq!(queue, [] as [trk_core::model::Issue; 0]);
    let dashboard = snapshot(&store);
    let waiting = &row(&dashboard, "r0vnded")["waiting"];
    assert_eq!(waiting["due"], false);
    assert_eq!(waiting["phase"], "scheduled");
    store.opts.now = Some("2026-11-20T10:00:01Z".parse().unwrap());
    store
        .write(HUMAN, false, |c| c.check_watch_register(42, None))
        .unwrap();
    let dashboard = snapshot(&store);
    let waiting = &row(&dashboard, "r0vnded")["waiting"];
    assert_eq!(waiting["phase"], "queued");
    assert!(waiting["queue_position"].is_null());
}

#[test]
fn wake_diagnostics_persist_without_reclassifying_new_lifecycles() {
    use trk_core::ops::{CheckResult, CheckRun};
    use trk_core::wake::{WakeDisposition, WakeStatus};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trk.db");
    let mut store = Store::install(&path, StoreOpts::default()).unwrap();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                title: "Missed wake".into(),
                ..Default::default()
            })
        })
        .unwrap();
    let blocker = store
        .write(HUMAN, false, |c| {
            let blocker = c.create(NewIssue {
                title: "Unfinished dependency".into(),
                ..Default::default()
            })?;
            c.dep_add(&blocker, &id)?;
            Ok(blocker)
        })
        .unwrap();
    let wake = WakeDisposition {
        status: WakeStatus::SendUnavailable,
        detail: "Pinned launcher has no send command".into(),
        next_action: Some("Configure send, then start a new session".into()),
    };
    let run = CheckRun {
        exit: Some(1),
        timed_out: false,
        output: "failure".into(),
    };
    store
        .write(HUMAN, false, |c| {
            c.check_run_record(&id, CheckResult::Failed, &run, 10, Some(&wake))
        })
        .unwrap();
    drop(store);
    let mut store = Store::open(&path, StoreOpts::default()).unwrap();
    let dashboard = snapshot(&store);
    assert!(dashboard.get("check_runs").is_none());
    assert!(dashboard.get("check_runner").is_none());
    assert!(dashboard.get("queue_runner").is_some());
    assert_eq!(dashboard["condition_runs"][0]["result"], "failed");
    assert_eq!(
        dashboard["condition_runs"][0]["wake"]["status"],
        "send_unavailable"
    );
    assert_eq!(
        dashboard["condition_runs"][0]["wake"],
        serde_json::to_value(&wake).unwrap()
    );
    assert_eq!(
        row(&dashboard, &id)["wake"],
        serde_json::to_value(&wake).unwrap()
    );
    assert_eq!(row(&dashboard, &id)["group"], "attention");
    assert!(
        row(&dashboard, &id)["attention"][0]
            .as_str()
            .unwrap()
            .starts_with("automation:")
    );
    let notes = store.read(None, |c| c.notes(&id)).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(notes[0]["body"].as_str().unwrap().contains("Next action:"));
    assert_eq!(notes[0]["wake"], serde_json::to_value(&wake).unwrap());

    // A newer lifecycle event, even within the same clock tick, invalidates attention.
    store
        .write(HUMAN, false, |c| {
            c.close(&blocker, "done", None, false)?;
            c.event(Some(&id), "set", json!({"title": "New lifecycle"}))?;
            let stale = WakeDisposition {
                status: WakeStatus::Stale,
                ..wake.clone()
            };
            c.check_run_record(&id, CheckResult::Skipped, &run, 11, Some(&stale))
        })
        .unwrap();
    let dashboard = snapshot(&store);
    assert_eq!(row(&dashboard, &id)["group"], "ready");
    assert_eq!(row(&dashboard, &id)["wake"], Value::Null);
    assert_eq!(dashboard["condition_runs"][0]["wake"]["status"], "stale");
    assert_eq!(store.read(None, |c| c.notes(&id)).unwrap().len(), 1);

    store
        .write(HUMAN, false, |c| {
            let none = WakeDisposition {
                status: WakeStatus::NotRequested,
                ..wake.clone()
            };
            c.check_run_record(&id, CheckResult::Retry, &run, 12, Some(&none))
        })
        .unwrap();
    assert_eq!(store.read(None, |c| c.notes(&id)).unwrap().len(), 1);
}

#[test]
fn queue_status_combines_intent_liveness_and_lock_ownership() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let host = Some("remote-queue-test-host");
    for enabled in [false, true] {
        store
            .write(HUMAN, false, |c| c.set_queue_enabled(enabled))
            .unwrap();
        let absent = if enabled { "down" } else { "stopped" };
        let idle = if enabled { "running" } else { "unmanaged" };
        let state = snapshot(&store);
        assert_eq!(state["queue"]["enabled"], enabled);
        assert_eq!(state["queue"]["status"], absent);
        assert_eq!(state["queue"]["runner"], Value::Null);

        // No condition is needed for a live watcher to own the queue lock.
        store
            .write(HUMAN, false, |c| c.check_watch_register(41, host))
            .unwrap();
        let state = snapshot(&store);
        assert_eq!(state["queue"]["status"], idle);
        assert_eq!(state["queue"]["runner"], state["queue_runner"]);
        assert_eq!(state["queue"]["runner"]["pid"], 41);

        // `busy` can come from an unverified lock belonging to another host.
        store
            .write(HUMAN, false, |c| {
                c.check_lock_take(41, Some("different-host"))
            })
            .unwrap();
        let state = snapshot(&store);
        assert_eq!(state["queue"]["runner"]["busy"], true);
        assert_eq!(state["queue"]["status"], idle);

        store
            .write(HUMAN, false, |c| c.check_lock_take(41, host))
            .unwrap();
        assert_eq!(snapshot(&store)["queue"]["status"], "working");

        // An expired heartbeat cannot turn a stale lock into a working runner.
        let expired = (jiff::Timestamp::now() - jiff::SignedDuration::from_secs(31)).to_string();
        store
            .conn()
            .execute("UPDATE check_watch SET heartbeat_at = ?1", [&expired])
            .unwrap();
        let state = snapshot(&store);
        assert_eq!(state["queue"]["status"], absent);
        assert!(state["queue"]["runner"].is_null());
        assert!(
            store
                .read(None, |c: &Ctx<'_>| c.check_lock())
                .unwrap()
                .is_some()
        );
        store
            .write(HUMAN, false, |c| {
                c.check_lock_release(41)?;
                c.check_watch_release(41, host)
            })
            .unwrap();
    }
}

#[test]
fn queue_status_rejects_a_stale_local_lock_even_if_its_pid_has_a_live_watcher() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let host = trk_core::system::hostname().unwrap();
    let pid = i64::from(std::process::id());
    store
        .write(HUMAN, false, |c| {
            c.check_watch_register(pid, Some(host))?;
            c.check_lock_take(pid, Some(host))
        })
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE check_lock SET started_at = '2000-01-01T00:00:00Z'",
            [],
        )
        .unwrap();
    for enabled in [false, true] {
        store
            .write(HUMAN, false, |c| c.set_queue_enabled(enabled))
            .unwrap();
        let state = snapshot(&store);
        assert_eq!(state["queue"]["runner"]["pid"], pid);
        assert_eq!(state["queue"]["runner"]["busy"], true);
        assert_eq!(
            state["queue"]["status"],
            if enabled { "running" } else { "unmanaged" }
        );
    }
}

#[test]
fn queue_enablement_changes_etag_without_issue_activity() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(
        &dir.path().join("trk.db"),
        StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    let before = snapshot(&store);
    store
        .write(HUMAN, false, |c| c.set_queue_enabled(true))
        .unwrap();
    let after = snapshot(&store);
    assert_eq!(after["generated_at"], before["generated_at"]);
    assert_eq!(after["issues"], before["issues"]);
    assert_eq!(after["activity"], before["activity"]);
    assert_eq!(after["queue"]["enabled"], true);
    assert_ne!(after["etag"], before["etag"]);
}

#[test]
fn supervisor_restart_state_and_diagnostics_change_etag_but_heartbeats_do_not() {
    use trk_core::queue::{QueueFailure, QueueSupervisor};
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let now = jiff::Timestamp::now();
    let mut supervisor = QueueSupervisor {
        pid: 41,
        host: "remote.invalid".into(),
        started_at: now.to_string(),
        heartbeat_at: now.to_string(),
    };
    store
        .write(HUMAN, false, |c| {
            c.set_queue_enabled(true)?;
            c.set_queue_supervisor(Some(&supervisor))
        })
        .unwrap();
    let restarting = snapshot(&store);
    assert_eq!(restarting["queue"]["status"], "restarting");
    assert_eq!(restarting["queue"]["supervisor"]["pid"], 41);
    assert!(restarting["queue"]["runner"].is_null());
    supervisor.heartbeat_at = (now + jiff::SignedDuration::from_secs(1)).to_string();
    store
        .write(HUMAN, false, |c| c.set_queue_supervisor(Some(&supervisor)))
        .unwrap();
    assert_eq!(snapshot(&store)["etag"], restarting["etag"]);
    supervisor.pid = 42;
    store
        .write(HUMAN, false, |c| c.set_queue_supervisor(Some(&supervisor)))
        .unwrap();
    let new_identity = snapshot(&store);
    assert_ne!(new_identity["etag"], restarting["etag"]);
    let failure = QueueFailure {
        at: now.to_string(),
        message: "runner crashed".into(),
        exit: None,
        signal: Some(9),
        consecutive_failures: 2,
        next_retry_at: Some((now + jiff::SignedDuration::from_secs(20)).to_string()),
    };
    store
        .write(HUMAN, false, |c| c.record_queue_failure(&failure))
        .unwrap();
    let failed = snapshot(&store);
    assert_ne!(failed["etag"], new_identity["etag"]);
    assert_eq!(failed["queue"]["last_failure"]["signal"], 9);
    store
        .write(HUMAN, false, |c| c.clear_queue_retry())
        .unwrap();
    let cancelled = snapshot(&store);
    assert_ne!(cancelled["etag"], failed["etag"]);
    assert!(cancelled["queue"]["last_failure"]["next_retry_at"].is_null());
    store
        .write(HUMAN, false, |c| c.set_queue_supervisor(None))
        .unwrap();
    let down = snapshot(&store);
    assert_eq!(down["queue"]["status"], "down");
    assert_eq!(down["queue"]["last_failure"]["message"], "runner crashed");
    store
        .write(HUMAN, false, |c| c.set_queue_enabled(false))
        .unwrap();
    let stopped = snapshot(&store);
    assert_eq!(stopped["queue"]["status"], "stopped");
    assert_eq!(
        stopped["queue"]["last_failure"],
        down["queue"]["last_failure"]
    );
}

#[test]
fn worker_content_changes_etag_except_supervisor_heartbeat() {
    use trk_core::queue::QueueSupervisor;
    use trk_core::worker::{WorkerSelection, WorkerStatus};
    let dir = tempfile::tempdir().unwrap();
    let store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let mut dashboard = store
        .read(None, |ctx| ctx.dashboard(0, &|_, _, _| None))
        .unwrap();
    let empty = dashboard.content_etag().unwrap();
    dashboard.workers.push(WorkerStatus {
        setting: store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap(),
        worker: "bugs".into(),
        configured: true,
        query: Some("type=bug".into()),
        slots: Some(1),
        owned: 0,
        resumptions: Vec::new(),
        occupied: 0,
        available: 1,
        intent: "disabled".into(),
        status: "stopped".into(),
        selection: WorkerSelection {
            decision: "empty".into(),
            issues: Vec::new(),
            error: None,
            release_backoff: None,
        },
        attempts: Vec::new(),
        supervisor: Some(QueueSupervisor {
            pid: 41,
            host: "remote.invalid".into(),
            started_at: "2026-01-01T00:00:00Z".into(),
            heartbeat_at: "2026-01-01T00:00:00Z".into(),
        }),
        log_path: dir.path().join("workers.log"),
        next_action: "start worker".into(),
    });
    let populated = dashboard.content_etag().unwrap();
    assert_ne!(populated, empty);
    dashboard.workers[0]
        .supervisor
        .as_mut()
        .unwrap()
        .heartbeat_at = "2026-01-01T00:00:10Z".into();
    assert_eq!(dashboard.content_etag().unwrap(), populated);
    dashboard.workers[0].supervisor.as_mut().unwrap().pid = 42;
    let replaced = dashboard.content_etag().unwrap();
    assert_ne!(replaced, populated);
    dashboard.workers[0].setting.last_dispatch = Some(json!({"decision": "full", "results": []}));
    let dispatched = dashboard.content_etag().unwrap();
    assert_ne!(dispatched, replaced);
    dashboard.workers[0].selection.error = Some(json!({"code": "invalid_query"}));
    let invalid = dashboard.content_etag().unwrap();
    assert_ne!(invalid, dispatched);
    dashboard.workers[0]
        .attempts
        .push(json!({"issue": "examp1e", "phase": "waiting"}));
    assert_ne!(dashboard.content_etag().unwrap(), invalid);
    let serialized = serde_json::to_value(&dashboard).unwrap();
    assert_eq!(serialized["workers"][0]["name"], "bugs");
    assert_eq!(serialized["workers"][0]["worker"], "bugs");
    assert_eq!(
        serialized["workers"][0]["last_dispatch"]["decision"],
        "full"
    );
}
