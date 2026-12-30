use super::*;
use trk_core::queue::{QueueFailure, QueueSupervisor};

fn action(e: &Fixture, token: &str, id: &str, body: &Value, status: u16) -> Value {
    request(
        curl(e, SOCKET, "automation/actions")
            .args(["-H", &format!("Idempotency-Key: {id}")])
            .args(json_body(&body.to_string())),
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
fn worker_pause_requires_review_of_current_owner_phase() {
    let e = setup();
    configure(&e, "\n[workers.review]\nquery='type=change'\nslots=1\n");
    // Let the test advance the isolated reservation without a dispatcher.
    let legacy = fs::File::create(e.root.join("tracker/queue-supervisor.lock")).unwrap();
    legacy.try_lock().unwrap();
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    store
        .write(OWNER, false, |c| c.set_worker_enabled("review", true))
        .unwrap();
    let attempt = store
        .write(AGENT, false, |c| {
            let attempt = c
                .reserve_worker("review", 1, "00001", ClaimOpts::default())?
                .unwrap();
            c.worker_phase(&attempt.id, "launching")?;
            Ok(attempt)
        })
        .unwrap();

    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let worker = || read(&e, &owner)["workers"][0].clone();
    let mut pause = json!({"confirmed":true,"revision":worker()["revision"],"control":{"pause_worker":{"worker":"review"}}});
    store
        .write(AGENT, false, |c| c.worker_phase(&attempt.id, "started"))
        .unwrap();
    assert_eq!(
        action(&e, &owner, &key(), &pause, 409)["error"]["code"],
        "stale_issue"
    );
    let current = worker();
    assert_eq!(current["enabled"], true);
    assert_eq!(current["owners"][0]["phase"], "started");
    pause["revision"] = current["revision"].clone();
    assert_eq!(action(&e, &owner, &key(), &pause, 200)["outcome"], "paused");
    let paused = worker();
    assert_eq!(paused["enabled"], false);
    assert_eq!(paused["owners"], current["owners"]);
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
    assert!(matches!(
        control("stop_queue")["outcome"].as_str(),
        Some("draining" | "stopped")
    ));
    wait_for_queue_status(&e, &owner, "stopped");
}

fn wait_for_queue_status(e: &Fixture, token: &str, status: &str) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let queue = read(e, token)["queue"].clone();
        if queue["status"] == status {
            return;
        }
        assert!(std::time::Instant::now() < deadline, "{queue}");
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[test]
fn queue_dashboard_returns_while_draining_and_can_force_stop_a_landing() {
    let e = setup();
    let repo = e.root.join("one");
    let worktree = e.root.join("issue-worktree");
    let started = e.root.join("verify-started");
    fs::create_dir(repo.join(".trk")).unwrap();
    fs::write(repo.join(".git/info/exclude"), "/.trk/\n").unwrap();
    fs::write(repo.join(".trk/config.toml"), format!(
        "schema = 2\n[run]\nbase = 'main'\nverify = \"touch '{}'; while :; do sleep 0.02; done\"\n",
        started.display(),
    )).unwrap();
    e.git(
        &repo,
        &[
            "worktree",
            "add",
            "-qb",
            "trk/00001",
            worktree.to_str().unwrap(),
        ],
    );
    e.git(
        &worktree,
        &["commit", "-q", "--allow-empty", "-m", "never publish"],
    );
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    store
        .write(AGENT, false, |c| {
            c.claim(
                "00001",
                ClaimOpts {
                    worktree: Some(worktree.to_string_lossy().into_owned()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    data(
        &e.cli(&worktree)
            .env("TRK_ACTOR", AGENT)
            .args([
                "wait",
                "00001",
                "--gate",
                "local-merged",
                "--reason",
                "verify asynchronously",
            ])
            .output()
            .unwrap(),
    );
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let control = |control: Value| {
        let body =
            json!({"confirmed":true,"revision":read(&e,&owner)["revision"],"control":control});
        action(&e, &owner, &key(), &body, 200)
    };
    assert_eq!(control(json!({"start_queue":{}}))["outcome"], "enabled");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !started.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "landing verify never started"
        );
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
    if std::env::var_os("TRK_TEST_BROWSER").is_some() {
        browser(&e, &origin, "drain-control");
    } else {
        assert_eq!(control(json!({"stop_queue":{}}))["outcome"], "draining");
        wait_for_queue_status(&e, &owner, "draining");
        assert!(matches!(
            control(json!({"stop_queue":{"force":true}}))["outcome"].as_str(),
            Some("interrupting" | "stopped")
        ));
    }
    wait_for_queue_status(&e, &owner, "stopped");
    let issue = e.trk(&repo, &["show", "00001"]);
    assert_eq!(issue["state"], "waiting");
    assert!(issue["waiting"]["result"].is_null(), "{issue}");
}

#[test]
fn automation_requires_a_separate_explicit_rex_binding() {
    let e = sessions::fixture();
    configure(
        &e,
        "\n[workers.review]\nquery='type=bug'\nslots=1\nrex_routing='fixed'\n",
    );
    let (_server, token) = sessions::server(&e);
    let row = &read(&e, &token)["workers"][0];
    assert_eq!(row["rex_routing"], "fixed");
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

fn rex_tick(e: &Fixture, cwd: &Path, extra: &[&str]) -> std::process::Output {
    e.cli(cwd)
        .env("PATH", format!("{}/tools:/usr/bin:/bin", e.root.display()))
        .env("TRK_TEST_REX", &e.root)
        .env("REX_SERVER", "not-the-configured-server")
        .args(["worker", "tick", "review"])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn automation_routes_default_rex_worker_tabs_by_stored_checkout() {
    for supervised in [false, true] {
        let e = sessions::fixture();
        let _children = sessions::Children(&e);
        configure(&e, "\n[workers.review]\nquery='state=open'\nslots=4\n");
        let primary = e.root.join("primary");
        let other = e.init("other", "main");
        e.create(&primary, ".", "Second primary issue", &["--id", "00002"]);
        e.create(&other, ".", "Other checkout", &["--id", "00003"]);
        e.trk(
            &e.root,
            &[
                "create",
                "Independent",
                "--id",
                "00004",
                "--field",
                "question=What next?",
                "--field",
                "scope=Review options.",
            ],
        );
        e.create(
            &other,
            ".",
            "Blocked",
            &["--id", "00005", "--blocked-by", "00004", "-p", "P0"],
        );
        e.create(
            &other,
            ".",
            "Beyond capacity",
            &["--id", "00006", "-p", "P3"],
        );

        let old_session = "session:cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let mut initial = sessions::state(&e);
        initial["session_targets"].as_array_mut().unwrap().extend([
            json!({"kind":"session", "session_id":old_session, "label":"Origin pane"}),
            json!({"kind":"session", "session_id":"session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee", "label":"Other"}),
        ]);
        fs::write(e.root.join("state"), initial.to_string()).unwrap();
        if supervised {
            // Model an enabled worker whose old binary had captured the start pane.
            Store::open(
                &e.root.join("tracker/trk.db"),
                trk_core::StoreOpts::default(),
            )
            .unwrap()
            .write(OWNER, false, |c| {
                c.set_worker_rex_destination(
                    "review",
                    &trk_core::rex::WorkerDestination {
                        launcher: Some("rex".into()),
                        target: trk_core::rex::RexTarget {
                            endpoint: "unix:///fixture/rex.sock".into(),
                            host_id: "11111111-1111-4111-8111-111111111111".into(),
                            instance_id: "22222222-2222-4222-8222-222222222222".into(),
                            session_id: old_session.into(),
                        },
                    },
                )
            })
            .unwrap();
        }

        let route = e.trk(&other, &["worker", "destination", "review"]);
        assert_eq!(route["rex_routing"], "repository");
        assert!(route["destination"].is_null());
        let preview = data(&rex_tick(&e, &other, &["--dry-run"]));
        assert_eq!(preview["rex_routing"], "repository");
        assert_eq!(preview["results"].as_array().unwrap().len(), 4);
        assert_eq!(sessions::state(&e), initial);
        for id in ["00001", "00002", "00003", "00004"] {
            let issue = e.trk(&other, &["show", id, "--with", "runs,claims"]);
            assert!(issue["claim"].is_null());
            assert_eq!(issue["runs"], json!([]));
            assert_eq!(issue["claims"], json!([]));
        }

        if supervised {
            let (_server, origin, token) = sessions::server_with_origin(&e);
            let review = &read(&e, &token)["workers"][0];
            assert_eq!(review["rex_routing"], "repository");
            assert!(review["destination"].is_null());
            let mut op = json!({"confirmed":true,"revision":review["revision"],
                "control":{"bind_worker":{"worker":"review","profile":"rex","session_id":old_session}}});
            action(&e, &token, &key(), &op, 409);
            browser(&e, &origin, "routing");
            op["control"] = json!({"start_worker":{"worker":"review"}});
            action(&e, &token, &key(), &op, 200);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
            loop {
                let status = read(&e, &token);
                let worker = &status["workers"][0];
                if worker["owners"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|o| o["phase"] == "started")
                    .count()
                    == 4
                {
                    assert_eq!(worker["available"], 0);
                    assert_eq!(status["queue"]["enabled"], false);
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "{status:#}");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        } else {
            let tick = data(&rex_tick(&e, &other, &[]));
            assert_eq!(tick["occupied_after"], 4);
            assert_eq!(data(&rex_tick(&e, &other, &[]))["decision"], "full");
        }

        let state = sessions::state(&e);
        let created = state["sessions"].as_array().unwrap();
        assert_eq!(created.len(), 2, "{created:?}");
        let session = |label: &str| {
            &created
                .iter()
                .find(|s| s["payload"]["label"] == label)
                .unwrap()["id"]
        };
        let windows = state["windows"].as_array().unwrap();
        assert_eq!(windows.len(), 4);
        let mut block_ids = std::collections::BTreeSet::new();
        for (id, target) in [
            ("00001", &json!(sessions::TARGET)),
            ("00002", &json!(sessions::TARGET)),
            ("00003", session("other")),
            ("00004", session("trk-independent")),
        ] {
            let issue = e.trk(&other, &["show", id, "--with", "runs"]);
            let pinned = &issue["runs"][0]["rex"];
            let window = windows
                .iter()
                .find(|w| w["label"].as_str().unwrap().starts_with(id))
                .unwrap();
            assert_eq!(&pinned["session_id"], target, "{id}");
            assert_eq!(&window["payload"]["session_id"], target, "{id}");
            assert_eq!(pinned["block_id"], window["reply"]["block_ids"][0]);
            assert!(block_ids.insert(pinned["block_id"].as_str().unwrap().to_owned()));
            if id != "00004" {
                assert_eq!(pinned["cwd"], issue["runs"][0]["worktree"]);
                assert!(pinned["cwd"].as_str().unwrap().ends_with(id));
            }
        }
        for id in ["00005", "00006"] {
            assert_eq!(e.trk(&other, &["show", id])["state"], "open");
        }
        assert!(!state["requests"].as_array().unwrap().iter().any(|r| {
            r["method"] == "target.resolve" && r["payload"]["queries"] == json!([sessions::CALLER])
        }));
    }
}

#[test]
fn automation_refuses_ambiguous_or_unauthorized_rex_worker_routes() {
    for (scenario, code) in [
        ("label", "ambiguous_reference"),
        ("folder", "ambiguous_reference"),
        ("reserved", "ambiguous_reference"),
        ("profile", "config_invalid"),
        ("server", "config_invalid"),
    ] {
        let e = sessions::fixture();
        configure(&e, "\n[workers.review]\nquery='state=open'\nslots=1\n");
        let primary = e.root.join("primary");
        let issue = match scenario {
            "label" => {
                let mut state = sessions::state(&e);
                state["session_targets"].as_array_mut().unwrap().push(json!({
                    "kind":"session", "session_id":"session:cccccccc-cccc-4ccc-8ccc-cccccccccccc", "label":"primary"
                }));
                fs::write(e.root.join("state"), state.to_string()).unwrap();
                "00001"
            }
            "folder" | "reserved" => {
                let other = e.init(
                    if scenario == "folder" {
                        "elsewhere/primary"
                    } else {
                        "trk-independent"
                    },
                    "main",
                );
                e.create(
                    &other,
                    ".",
                    "Conflicting folder",
                    &["--id", "00002", "-p", "P0"],
                );
                "00002"
            }
            _ => {
                fs::create_dir(primary.join(".trk")).unwrap();
                let overlay = if scenario == "profile" {
                    "schema=2\n[launcher]\nuse=['other']\n[launcher.profiles.other]\ndriver='rex'\nserver='unix:///fixture/rex.sock'\n"
                } else {
                    "schema=2\n[launcher.profiles.rex]\ndriver='rex'\nserver='unix:///other/rex.sock'\n"
                };
                fs::write(primary.join(".trk/config.toml"), overlay).unwrap();
                "00001"
            }
        };
        let out = rex_tick(&e, &primary, &[]);
        let result = envelope(&out);
        assert!(!out.status.success(), "{scenario}: {result:#}");
        assert_eq!(result["error"]["code"], code, "{scenario}: {result:#}");
        let after = e.trk(&primary, &["show", issue, "--with", "claims,runs"]);
        assert_eq!(after["state"], "open");
        assert_eq!(after["claims"], json!([]));
        assert_eq!(after["runs"], json!([]));
        let state = sessions::state(&e);
        assert_eq!(state["windows"], json!([]));
        assert_eq!(state["sessions"], json!([]));
        if scenario != "label" {
            assert_eq!(state["requests"], json!([]), "{scenario}");
        }
    }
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

fn seed_worker_attempts(store: &mut Store) {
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
            c.claim("00002", trk_core::ops::ClaimOpts::default())?;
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
                        facts: std::collections::BTreeMap::new(),
                        receipt: Some(GateReceipt {
                            bindings: [("wait_id".into(), json!(wait.wait_id))].into(),
                            evidence: std::collections::BTreeMap::new(),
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
}

#[test]
fn automation_reports_worker_release_backoff() {
    let e = setup();
    configure(&e, "\n[workers.cooldown]\nquery='id=00001'\nslots=1\n");
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    store
        .write(AGENT, false, |c| {
            let attempt = c
                .reserve_worker("cooldown", 1, "00001", ClaimOpts::default())?
                .unwrap();
            c.worker_phase(&attempt.id, "launching")?;
            c.worker_phase(&attempt.id, "started")?;
            c.release_claim("00001", false, Some("External dependency unavailable"))
        })
        .unwrap();
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let state = read(&e, &owner);
    let cooldown = &state["workers"][0];
    assert_eq!(cooldown["worker"], "cooldown");
    assert_eq!(cooldown["available"], 1);
    assert_eq!(cooldown["selection"]["decision"], "release_backoff");
    assert_eq!(cooldown["selection"]["release_backoff"]["issue"], "00001");
    browser(&e, &origin, "release-backoff");
}

#[test]
fn automation_distinguishes_queued_resumption_from_running_owner() {
    let e = setup();
    configure(&e, "\n[workers.review]\nquery='type=change'\nslots=1\n");
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    for (actor, id) in [(AGENT, "00001"), ("agent:omp:running", "00002")] {
        store
            .write(actor, false, |c| {
                let attempt = c
                    .reserve_worker(
                        "review",
                        1,
                        id,
                        ClaimOpts {
                            terminal: Some(format!("fixture-{id}")),
                            ..Default::default()
                        },
                    )?
                    .unwrap();
                c.worker_phase(&attempt.id, "launching")?;
                c.worker_phase(&attempt.id, "started")?;
                if id == "00001" {
                    c.wait(
                        id,
                        WaitOpts {
                            reason: Some("Human review".into()),
                            ..Default::default()
                        },
                    )?;
                }
                Ok(())
            })
            .unwrap();
    }
    store
        .write(AGENT, false, |c| {
            assert!(
                c.request_chat_resume("00001", "Continue after review")?
                    .is_none()
            );
            Ok(())
        })
        .unwrap();
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let panel = read(&e, &owner);
    let review = &panel["workers"][0];
    assert_eq!(review["resumptions"], json!(["00001"]));
    assert_eq!(review["owned"], 2);
    assert_eq!(review["occupied"], 1);
    assert_eq!(review["available"], 0);
    assert_eq!(local(&e, "issues/00001")["waiting"]["resumption"], "chat");
    browser(&e, &origin, "resumption");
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
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    seed_worker_attempts(&mut store);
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
    assert_eq!(review["owners"][0]["occupies_slot"], false);
    assert_eq!(review["owned"], 1);
    assert_eq!(review["occupied"], 0);
    assert_eq!(review["selection"]["decision"], "no_match");
    assert_eq!(review["available"], 1);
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
