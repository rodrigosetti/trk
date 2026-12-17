use super::*;
use trk_core::queue::{QueueFailure, QueueSupervisor};

fn action(e: &Fixture, token: &str, id: &str, body: &Value, status: u16) -> Value {
    request(
        curl(e, SOCKET, "automation/actions").args([
            "-H",
            &format!("Idempotency-Key: {id}"),
            "--json",
            &body.to_string(),
        ]),
        token,
        status,
    )
}

fn read(e: &Fixture, token: &str) -> Value {
    request(&mut curl(e, SOCKET, "automation"), token, 200)
}

fn configure(e: &Fixture, config: &str) {
    let path = e.root.join("tracker/config.toml");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str(config);
    fs::write(path, text).unwrap();
}

#[test]
fn automation_rejects_agents_stale_reviews_and_path_or_command_inputs() {
    let e = setup();
    configure(&e, "\n[workers.review]\nquery='type=change'\nslots=1\n");
    let (mut store, run) = managed(&e);
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let grant = operation(
        &e,
        &owner,
        &key(),
        &json!({"delegate":{"run_id":run,"generation":1}}),
        200,
    );
    let agent = grant["token"].as_str().unwrap();
    let initial = read(&e, &owner);
    assert_eq!(
        initial["workers"][0]["selection"]["issues"],
        json!(["00002"])
    );
    assert_eq!(initial["workers"][0]["enabled"], false);
    assert_eq!(initial["queue"]["enabled"], false);
    assert!(!local(&e, "dashboard").to_string().contains("log_path"));
    let scheduler = request(&mut curl(&e, SOCKET, "scheduler"), agent, 200);
    assert_eq!(scheduler, initial["queue"]["scheduler"]);
    browser(&e, &origin, "idle");
    assert_eq!(scheduler, local(&e, "dashboard")["queue"]["scheduler"]);
    assert_eq!(scheduler["global"]["used"], 0);
    assert_eq!(scheduler["operations"], json!([]));
    request(
        &mut curl(&e, SOCKET, "scheduler?path=/tmp/other"),
        agent,
        400,
    );
    for path in ["automation", "automation/log"] {
        request(&mut curl(&e, SOCKET, path), agent, 403);
        request(
            &mut curl(&e, SOCKET, &format!("{path}?path=/tmp/other")),
            &owner,
            400,
        );
    }
    let log = e.root.join("tracker/queue.log");
    let mut text = "x".repeat(40000);
    text.push_str("<script>untrusted</script>\n");
    fs::write(&log, &text).unwrap();
    let tail = request(&mut curl(&e, SOCKET, "automation/log"), &owner, 200);
    assert_eq!(tail["text"], text[text.len() - 32768..]);
    fs::remove_file(&log).unwrap();
    symlink(e.root.join("tracker/config.toml"), &log).unwrap();
    request(&mut curl(&e, SOCKET, "automation/log"), &owner, 500);
    let mut op = json!({"confirmed":true,"revision":initial["workers"][0]["revision"],"control":{"start_worker":{"worker":"review"}}});
    action(&e, agent, &key(), &op, 403);
    op["confirmed"] = json!(false);
    action(&e, &owner, &key(), &op, 400);
    op["confirmed"] = json!(true);
    let mut invalid = op.clone();
    invalid["control"]["start_worker"]["command"] = json!("false");
    action(&e, &owner, &key(), &invalid, 422);
    configure(&e, "\n# changed after review\n");
    assert_eq!(
        action(&e, &owner, &key(), &op, 409)["error"]["code"],
        "stale_issue"
    );
    assert_eq!(read(&e, &owner)["workers"][0]["enabled"], false);
    let queue = json!({"confirmed":true,"revision":read(&e,&owner)["revision"],"control":{"start_queue":{}}});
    action(&e, agent, &key(), &queue, 403);
    store
        .write(OWNER, false, |c| {
            c.set_queue_enabled(true)?;
            c.set_queue_enabled(false)
        })
        .unwrap();
    action(&e, &owner, &key(), &queue, 409);
    assert_eq!(read(&e, &owner)["queue"]["status"], "stopped");
}

#[test]
fn confirmed_queue_control_uses_the_local_listener_and_does_not_stop_it() {
    let e = setup();
    let (server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let control = |command: &str| {
        let body = json!({"confirmed":true,"revision":read(&e,&owner)["revision"],"control":{(command):{}}});
        let id = key();
        let result = action(&e, &owner, &id, &body, 200);
        assert_eq!(action(&e, &owner, &id, &body, 200), result);
        result
    };
    assert_eq!(control("start_queue")["outcome"], "enabled");
    let queue = &read(&e, &owner)["queue"];
    assert_eq!(queue["runner"]["pid"], server.0.id());
    assert_eq!(queue["supervisor"]["pid"], server.0.id());
    assert_eq!(control("stop_queue")["outcome"], "stopped");
    assert_eq!(read(&e, &owner)["queue"]["status"], "stopped");
}

#[test]
fn automation_requires_a_separate_explicit_rex_binding() {
    let e = sessions::fixture();
    configure(&e, "\n[workers.review]\nquery='type=bug'\nslots=1\n");
    let (_server, token) = sessions::server(&e);
    let row = &read(&e, &token)["workers"][0];
    assert!(row["destination"].is_null());
    let mut op = json!({"confirmed":true,"revision":row["revision"],"control":{"start_worker":{"worker":"review"}}});
    action(&e, &token, &key(), &op, 409);
    op["control"] =
        json!({"bind_worker":{"worker":"review","profile":"rex","session_id":sessions::TARGET}});
    let id = key();
    assert_eq!(action(&e, &token, &id, &op, 200)["outcome"], "bound");
    assert_eq!(action(&e, &token, &id, &op, 200)["outcome"], "bound");
    action(&e, &token, &key(), &op, 409);
    let after = read(&e, &token);
    assert_eq!(
        after["workers"][0]["destination"]["session_id"],
        sessions::TARGET
    );
    assert_eq!(after["workers"][0]["enabled"], false);
    assert_eq!(after["queue"]["enabled"], false);
    assert!(!after.to_string().contains("rex.sock"));
}

// Optional real-browser assertions exercise the same HTTP fixture without a
// production clock override, live launcher, or foreground watcher.
pub(super) fn browser(e: &Fixture, origin: &str, state: &str) {
    if std::env::var_os("TRK_TEST_BROWSER").is_none() {
        return;
    }
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/automation.mjs");
    let mut child = e
        .command("node", &e.root)
        .arg(script)
        .args([origin, state])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    write!(child.stdin.take().unwrap(), "{}", code(e, origin)).unwrap();
    assert!(child.wait().unwrap().success());
}

#[test]
fn automation_reports_execution_backoff_and_waiting_ownership() {
    let e = setup();
    configure(
        &e,
        "\n[workers.review]\nquery='type=change'\nslots=1\n[workers.retry]\nquery='type=bug'\nslots=2\n[workers.idle]\nquery='state=closed'\nslots=1\n",
    );
    e.create(
        &e.root.join("one"),
        ".",
        "Unconfirmed launch",
        &["--id", "00003"],
    );
    let mut store = Store::open(&e.root.join("tracker/trk.db"), Default::default()).unwrap();
    store
        .write("agent:omp:interrupted", false, |c| {
            let attempt = c
                .reserve_worker("retry", 2, "00003", ClaimOpts::default())?
                .unwrap();
            c.worker_phase(&attempt.id, "launching")
        })
        .unwrap();
    store
        .write(AGENT, false, |c| {
            let attempt = c
                .reserve_worker(
                    "review",
                    1,
                    "00001",
                    ClaimOpts {
                        agent: Some("implementer".into()),
                        terminal: Some("fixture".into()),
                        ..Default::default()
                    },
                )?
                .unwrap();
            c.worker_phase(&attempt.id, "launching")?;
            c.worker_phase(&attempt.id, "started")?;
            c.wait(
                "00001",
                WaitOpts {
                    reason: Some("Human review".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    store
        .write(OWNER, false, |c| {
            use trk_core::gate::{
                DisplaySchema, GateObservation, GateOutcome, GateProtocol, GateReceipt,
            };
            use trk_core::waits::{GateEvidence, GatePurpose, GateSchedule, GatedWait};
            c.claim("00002", Default::default())?;
            c.wait_gated(
                "00002",
                "Review publication",
                GatedWait {
                    gate: "publish".into(),
                    definition_fingerprint: "fixture-v1".into(),
                    inputs: json!({}),
                    context: json!({}),
                    handler: json!({"argv":["not-for-browser"]}),
                    display: DisplaySchema::default(),
                    schedule: GateSchedule {
                        interval_seconds: 30,
                        timeout_ms: 60000,
                        next_check_at: "2020-01-01T00:00:00Z".into(),
                        deadline: None,
                    },
                    on_pass: trk_core::model::OnPass::Close,
                    purpose: GatePurpose::Completion,
                    obligations: json!({}),
                },
            )?;
            let wait = c.accepted_wait("00002")?.unwrap();
            let (attempt, started, _) = c.begin_gate_attempt("00002", &wait.wait_id)?.unwrap();
            c.record_gate_result(
                "00002",
                &wait.wait_id,
                &attempt,
                &started,
                GateEvidence::Observation {
                    observation: GateObservation {
                        protocol: GateProtocol::V1,
                        outcome: GateOutcome::Satisfied,
                        summary: "Published revision".into(),
                        primary_link: None,
                        facts: Default::default(),
                        receipt: Some(GateReceipt {
                            bindings: [("wait_id".into(), json!(wait.wait_id))].into(),
                            evidence: Default::default(),
                            attestations: vec!["publication".into()],
                        }),
                    },
                },
            )?;
            c.set_worker_enabled("review", true)?;
            c.set_worker_enabled("review", false)?;
            c.set_worker_enabled("retry", true)?;
            c.set_worker_enabled("removed", true)?;
            c.set_worker_enabled("removed", false)?;
            c.set_queue_enabled(true)
        })
        .unwrap();
    // The pre-migration supervisor held this lock exclusively. The API
    // remains available but must not dispatch or report queue PID as owner.
    let legacy = fs::File::create(e.root.join("tracker/queue-supervisor.lock")).unwrap();
    legacy.try_lock().unwrap();
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let down = read(&e, &owner);
    assert_eq!(down["queue"]["status"], "down");
    assert!(
        down["workers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["status"] == "conflict")
    );
    browser(&e, &origin, "down");
    let host = "fixture.remote.invalid";
    let now = jiff::Timestamp::now();
    store
        .write(OWNER, false, |c| {
            c.set_worker_enabled("idle", true)?;
            c.set_queue_supervisor(Some(&QueueSupervisor {
                pid: 501,
                host: host.into(),
                started_at: now.to_string(),
                heartbeat_at: now.to_string(),
            }))?;
            c.record_worker_failure(
                "retry",
                &QueueFailure {
                    at: now.to_string(),
                    message: "Launcher unavailable".into(),
                    exit: Some(1),
                    signal: None,
                    consecutive_failures: 2,
                    next_retry_at: Some((now + jiff::SignedDuration::from_mins(5)).to_string()),
                },
            )?;
            c.check_watch_register(502, Some(host))?;
            c.check_lock_take(502, Some(host))?;
            c.check_lock_current(502, Some(host), Some("00002"), 60)
        })
        .unwrap();
    drop(legacy);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let state = loop {
        let state = read(&e, &owner);
        if state["workers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|w| w["status"] == "backoff")
        {
            break state;
        }
        assert!(std::time::Instant::now() < deadline, "{state}");
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert_eq!(state["queue"]["status"], "working");
    assert_eq!(state["queue"]["runner"]["running"][0]["issue_id"], "00002");
    assert_eq!(state["schedule"].as_array().unwrap().len(), 1);
    assert_eq!(state["schedule"][0]["phase"], "running");
    let scheduler = local(&e, "scheduler");
    assert!(!scheduler.to_string().contains("not-for-browser"));
    assert_eq!(scheduler["operations"][0]["issue_id"], "00002");
    assert_eq!(scheduler["checks"], state["queue"]["scheduler"]["checks"]);
    let admission = &scheduler["checks"][0]["admission"];
    assert!(admission.is_object());
    assert_eq!(admission, &state["schedule"][0]["admission"]);
    assert_eq!(
        admission,
        &local(&e, "issues/00002")["waiting"]["admission"]
    );
    assert_eq!(
        state["attempts"][0]["result"]["evidence"]["observation"]["receipt"]["bindings"]["wait_id"],
        state["schedule"][0]["wait_id"]
    );
    assert!(!state.to_string().contains("not-for-browser"));
    let rows = state["workers"].as_array().unwrap();
    let review = rows.iter().find(|w| w["worker"] == "review").unwrap();
    assert_eq!(review["intent"], "paused");
    assert_eq!(review["owners"][0]["state"], "waiting");
    assert_eq!(review["selection"]["decision"], "full");
    assert_eq!(review["available"], 0);
    assert!(rows.iter().any(|w| w["status"] == "backoff"));
    assert!(
        rows.iter()
            .any(|w| w["worker"] == "idle" && w["status"] == "running")
    );
    assert!(
        rows.iter()
            .any(|w| w["worker"] == "removed" && w["status"] == "unconfigured")
    );
    browser(&e, &origin, "working");
}
