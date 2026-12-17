use super::{Attempt, Duration, Env, GatedWait, Instant, Interrupt, Lock, invoke, json};
use crate::check::group_alive;
use crate::env::Location;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use trk_core::execution::Kind;
use trk_core::model::OnPass;
use trk_core::ops::{ClaimOpts, NewIssue};
use trk_core::system::hostname;
use trk_core::waits::{GatePurpose, GateSchedule};

const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "change"
[types.change]
repository = "optional"
fields = []
[routes.change]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
tools = { mode = "unrestricted" }
[workflows.notes]
workspace = "session_directory"
deliverable = "notes"
[compute]
default = "compute.test"
[compute.profiles.test]
harness = "harnesses.test"
[harnesses.test]
command = "test"
tool_policy = { unrestricted = [] }
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{name}"]
send = ["/usr/bin/true", "{name}", "{text}"]
"#;

#[test]
fn authorization_expiry_blocks_handler_and_allows_subsequent_check() {
    const ACTOR: &str = "agent:omp:deadline-test";
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path().join(".trk");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("config.toml"), CONFIG).unwrap();
    let env = Env::at(
        Location {
            root: temp.path().into(),
            home: trk_core::context::TrackerHome::new(dir.clone()),
            project_git: None,
            git: None,
        },
        &crate::Global {
            actor: Some(ACTOR.into()),
            dir: None,
            format: None,
            json: true,
            no_color: true,
        },
    )
    .unwrap();
    let mut store = trk_core::Store::install(&env.loc.home.db, env.store_opts().unwrap()).unwrap();
    let id = store
        .write(ACTOR, false, |c| {
            let id = c.create(NewIssue {
                title: "Authorization deadline".into(),
                ..Default::default()
            })?;
            c.claim(
                &id,
                ClaimOpts {
                    terminal: Some("deadline-test".into()),
                    launcher: Some("fixture".into()),
                    host: hostname().map(str::to_owned),
                    ..Default::default()
                },
            )?;
            Ok(id)
        })
        .unwrap();
    let gate = GatedWait {
        gate: "deadline".into(),
        definition_fingerprint: "sha256:test".into(),
        inputs: json!({}),
        context: json!({"issue": id}),
        handler: json!({
            "argv": ["/bin/sh", "-c", "touch handler-marker; printf 'handler succeeded'"],
            "cwd": temp.path(),
        }),
        display: trk_core::gate::DisplaySchema::default(),
        schedule: GateSchedule {
            interval_seconds: 300,
            timeout_ms: 1000,
            next_check_at: "2026-12-09T00:00:00Z".into(),
            deadline: None,
        },
        on_pass: OnPass::Wake,
        purpose: GatePurpose::Prerequisite,
        obligations: json!({}),
    };
    store
        .write(ACTOR, false, |c| {
            c.wait_gated(&id, "observe deadline", gate.clone())
        })
        .unwrap();
    let accepted = store.read(None, |c| c.accepted_wait(&id)).unwrap().unwrap();
    let issue = store.read(None, |c| c.issue(&id)).unwrap();
    let context = Attempt {
        env: &env,
        issue: &issue,
        accepted: &accepted,
        gate: &gate,
        id: "attempt-deadline",
        started_at: &accepted.accepted_at,
        recovery: false,
    };
    let interrupt = Interrupt::new().unwrap();
    let reserve = |store: &mut trk_core::Store| {
        store
            .write(ACTOR, false, |c| {
                c.reserve_execution(&id, Kind::Gate, Some(&accepted))
            })
            .unwrap()
    };
    let mut owner = super::super::lock(&env, ACTOR).unwrap().unwrap();
    let mut lock = Lock::new(&owner, reserve(&mut store));
    let deadline = Instant::now() + Duration::from_secs(1);
    let pgid = Arc::new(AtomicU32::new(0));
    let child_pgid = Arc::clone(&pgid);
    // Hold authorization past the actual deadline, independent of scheduler speed.
    // This hook runs after the durable group transaction, before the barrier token.
    lock.after_authorization = Some(Box::new(move |pid| {
        child_pgid.store(pid, Ordering::Relaxed);
        std::thread::sleep(
            deadline.saturating_duration_since(Instant::now()) + Duration::from_millis(1),
        );
    }));
    let result = invoke(
        &context,
        &mut lock,
        &gate.handler,
        &json!({}),
        deadline,
        &interrupt,
        false,
    )
    .unwrap();
    assert!(
        !temp.path().join("handler-marker").exists(),
        "expired authorization executed the handler"
    );
    let evidence = result.expect_err("expired authorization must time out");
    assert_eq!(
        serde_json::to_value(evidence).unwrap()["error"]["code"],
        "timeout"
    );
    assert!(lock.child.is_none());
    assert!(!group_alive(i64::from(pgid.load(Ordering::Relaxed))));
    assert!(
        store
            .read(None, |c: &trk_core::Ctx<'_>| c.check_lock())
            .unwrap()
            .unwrap()
            .3
            .is_none()
    );
    lock.release().unwrap();
    drop(lock);
    owner.release().unwrap();

    // A fresh queue owner must be able to authorize and finish an in-budget check.
    let mut owner = super::super::lock(&env, ACTOR).unwrap().unwrap();
    let mut next = Lock::new(&owner, reserve(&mut store));
    let output = invoke(
        &context,
        &mut next,
        &gate.handler,
        &json!({}),
        Instant::now() + Duration::from_secs(2),
        &interrupt,
        false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(output, b"handler succeeded");
    assert!(temp.path().join("handler-marker").exists());
    next.release().unwrap();
    drop(next);
    owner.release().unwrap();
    assert!(
        store
            .read(None, |c: &trk_core::Ctx<'_>| c.check_lock())
            .unwrap()
            .is_none()
    );
}
