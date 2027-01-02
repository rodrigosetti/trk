//! Real HTTP + CLI and isolated launcher protocols. No installed terminal or agent.
use super::issues::post;
use super::*;

#[path = "terminal.rs"]
pub(in crate::server) mod terminal;

const ISSUE: &str = "00001";
pub(super) const TARGET: &str = "session:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
pub(super) const CALLER: &str = "block:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

pub(super) fn fixture() -> Fixture {
    let e = Fixture::installed(&["install", "--minimal"]);
    let config = trk_core::seed::BUNDLE_CONFIG
        .replace("{{COMPOSITION}}", "local")
        .replace("{{EMAIL_LINE}}", "email = 'owner@example.org'")
        .replace(
            "use = [\"herdr\", \"hc\", \"tmux\"]",
            "use = ['rex', 'herdr', 'hc', 'tmux']",
        )
        .replace("send_delay = 5", "send_delay = 0");
    fs::write(
        e.root.join("tracker/config.toml"),
        format!(
            "{config}\n[launcher.profiles.rex]\ndriver='rex'\nserver='unix:///fixture/rex.sock'\n"
        ),
    )
    .unwrap();
    let repo = e.init("primary", "main");
    e.create(&repo, ".", "Browser launch", &["--id", ISSUE]);
    let tools = e.root.join("tools");
    fs::create_dir(&tools).unwrap();
    for (name, script) in [
        ("rex", include_str!("../../cli/rex_server.py")),
        ("omp", "#!/bin/sh\nexec sleep 20\n"),
        (
            "tmux",
            r#"#!/bin/sh
set -eu
[ -z "${REX_BLOCK-}${REX_SERVER-}${REX_CLIENT-}${TRK_RUN_ID-}${TRK_ACTOR-}" ] || exit 9
cd "$TRK_TEST_REX"
case "$1" in
-V) echo fixture ;;
new-session) echo start >> starts; echo '$47' ;;
has-session) [ "$3" = '$47' ] ;;
send-keys) [ "$3" = '$47' ]; printf '%s\n' "$5" >> messages ;;
*) exit 1 ;;
esac
"#,
        ),
        (
            "hc",
            r#"#!/bin/sh
set -eu
cd "$TRK_TEST_REX"
case "$1" in
ls) echo '{"terminals":[]}' ;;
run) echo start >> starts; echo '{"address":"hc/42"}' ;;
send) printf '%s\n%s\n' "$2" "$3" >> messages ;;
*) exit 1 ;;
esac
"#,
        ),
        (
            "herdr-app",
            r#"#!/bin/sh
set -eu
cd "$TRK_TEST_REX"
case "$1:${2-}" in
ls:) if [ -e ui ]; then cat ui; else echo '{"spaces":[]}'; fi ;;
do:space.new)
    [ "$3" = --name ] && [ "$5" = --folder ]
    echo start >> starts
    printf '{"spaces":[{"id":"test","name":"%s","folder":"%s","tabs":[{"id":"t","terminals":[{"pane":"p","terminal":"herdr/41"}]}]}]}' "$4" "$6" > ui
    echo '{"space":"test","tab":"t","terminal":"herdr/41"}' ;;
*) exit 1 ;;
esac
"#,
        ),
    ] {
        let path = tools.join(name);
        fs::write(&path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(e.root.join("state"), json!({
        "calls":[], "requests":[], "windows":[], "blocks":[], "sessions":[], "closed_blocks":[],
        "session_targets":[{"kind":"session","session_id":TARGET,"label":"primary"}],
        "caller_target":{"kind":"block","block_id":CALLER,"session_id":"session:cccccccc-cccc-4ccc-8ccc-cccccccccccc", "window_id":"window:dddddddd-dddd-4ddd-8ddd-dddddddddddd"}
    }).to_string()).unwrap();
    e
}

pub(super) fn server(e: &Fixture) -> (Process, String) {
    let (server, _, token) = server_with_origin(e);
    (server, token)
}

pub(super) fn server_with_origin(e: &Fixture) -> (Process, String, String) {
    let mut server = Process(
        e.cli(&e.root)
            .args(["server", "run"])
            .env("PATH", format!("{}/tools:/usr/bin:/bin", e.root.display()))
            .env("TRK_TEST_REX", &e.root)
            .env("REX_BLOCK", CALLER)
            .env("REX_CLIENT", "not-a-browser")
            .env("REX_SERVER", "wrong")
            .env("TRK_RUN_ID", "not-the-operator")
            .env("TRK_AUTHORITY_GENERATION", "91")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let ready = startup(&mut server);
    assert_eq!(ready["ok"], true, "{ready}");
    let origin = ready["data"]["origin"].as_str().unwrap().to_owned();
    let token = human(e, &origin);
    (server, origin, token)
}

fn action(e: &Fixture, token: &str, id: &str, body: &Value, status: u16) -> Value {
    request(
        curl(e, SOCKET, "session-actions")
            .args(["-H", &format!("Idempotency-Key: {id}")])
            .args(json_body(&body.to_string())),
        token,
        status,
    )
}

fn preview(e: &Fixture, token: &str, destination: &Value) -> Value {
    let data = post(
        e,
        token,
        "run-preview",
        &json!({"issue": ISSUE,"destination":destination}),
        200,
    );
    assert_eq!(data["workspace"]["worktree"], data["workspace"]["cwd"]);
    assert!(data["workspace"]["cwd"].as_str().unwrap().ends_with(ISSUE));
    assert_eq!(data["routing"]["landing"], "local_merge");
    assert_eq!(
        data["repository"]["primary_root"],
        e.root.join("primary").to_str().unwrap()
    );
    assert_ne!(
        data["manifests"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(&data["destination"], destination);
    json!({"launch":{"issue":ISSUE,"destination":destination,"approval":data["approval"]}})
}

fn runs(e: &Fixture, token: &str) -> Value {
    request(&mut curl(e, SOCKET, "issues/00001/runs"), token, 200)
}

#[test]
fn cli_and_web_keep_run_history_attributed_across_claim_changes() {
    use trk_core::ops::{ClaimOpts, WaitOpts};
    use trk_core::run::RunOpts;

    const HUMAN: &str = "human:owner@example.org";
    const AGENT: &str = "agent:omp:history-fixture";
    let e = fixture();
    let mut store = trk_core::Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let wake = |c: &trk_core::Ctx<'_>, detail: &str| {
        c.event(
            Some(ISSUE),
            "note",
            json!({"body":detail, "wake":{"status":"delivery_failed", "detail":detail}}),
        )
    };
    let start = |c: &trk_core::Ctx<'_>, label: &str| {
        let claim = c.claim(
            ISSUE,
            ClaimOpts {
                host: trk_core::system::hostname().map(str::to_owned),
                launcher: Some("tmux".into()),
                terminal: Some("$47".into()),
                ..Default::default()
            },
        )?;
        let run = c.prepare_run(claim.id, RunOpts::default())?;
        if label != "reopened" {
            c.event(
                Some(ISSUE),
                "set",
                json!({"launch_plan":{
                    "run_id":run.id, "workspace":{"cwd":label},
                    "identity":{"launcher":"tmux", "session_dir":format!("{label}-session")},
                }}),
            )?;
        }
        c.run_phase(&run.id, "launching")?;
        c.run_phase(&run.id, "started")?;
        Ok(run.id)
    };
    let wait = |c: &trk_core::Ctx<'_>| {
        c.wait(
            ISSUE,
            WaitOpts {
                reason: Some("Pause the fixture run".into()),
                ..Default::default()
            },
        )
    };
    let first = store
        .write(AGENT, false, |c| {
            let run = start(c, "first")?;
            wake(c, "old wake")?;
            wait(c)?;
            c.resume_chat(ISSUE, "Continue the original run")?;
            c.release_claim(ISSUE, false, None)?;
            wake(c, "after restored claim released")?;
            Ok(run)
        })
        .unwrap();
    let second = store
        .write("agent:omp:history-reopened", false, |c| {
            let run = start(c, "reopened")?;
            wake(c, "before reopen")?;
            wait(c)?;
            Ok(run)
        })
        .unwrap();
    store
        .write(HUMAN, false, |c| {
            c.reopen(ISSUE, None)?;
            wake(c, "unowned after reopen")?;
            c.claim(ISSUE, ClaimOpts::default())?;
            wake(c, "unowned by any run")?;
            c.release_claim(ISSUE, false, None)
        })
        .unwrap();
    let third = store
        .write("agent:omp:history-current", false, |c| start(c, "current"))
        .unwrap();
    for (run, text) in [(&first, "first receipt"), (&second, "second receipt")] {
        store
            .conn()
            .execute(
                "INSERT INTO run_inbox
                 (message_id,run_id,generation,source,actor,text,state,created_at)
                 VALUES (?1,?2,1,'trk-send',?3,?1,'staged','2026-01-01T00:00:00Z')",
                rusqlite::params![text, run, AGENT],
            )
            .unwrap();
    }

    let (_server, token) = server(&e);
    let cli = e.trk(&e.root, &["runs", ISSUE]);
    let web = runs(&e, &token);
    assert_eq!(
        web["current"],
        json!({"run_id":third,"generation":1,"wait_id":null})
    );
    assert_eq!(web["can_wait"], false);
    assert_eq!(web["runs"].as_array().unwrap().len(), 3);
    for (index, (run, label, detail, receipt)) in [
        (
            &first,
            Some("first"),
            Some("after restored claim released"),
            Some("first receipt"),
        ),
        (&second, None, Some("before reopen"), Some("second receipt")),
        (&third, Some("current"), None, None),
    ]
    .into_iter()
    .enumerate()
    {
        let row = &web["runs"][index];
        assert_eq!(row["id"], run.as_str());
        assert_eq!(row["delivery"]["wake"]["detail"], json!(detail));
        let inbox = row["delivery"]["inbox"].as_array().unwrap();
        assert_eq!(inbox.len(), usize::from(receipt.is_some()));
        if let Some(text) = receipt {
            assert_eq!(inbox[0]["text"], text);
            assert_eq!(inbox[0]["run_id"], run.as_str());
        }
        if let Some(label) = label {
            assert_eq!(row["workspace"], json!({"cwd":label}));
            assert_eq!(row["session_dir"], format!("{label}-session"));
        } else {
            assert!(row.get("workspace").is_none());
            assert!(row.get("session_dir").is_none());
        }
        assert_eq!(
            row["terminal_presence"],
            if index == 2 { json!(true) } else { Value::Null }
        );
    }
    assert_eq!(cli.as_array().unwrap().len(), 3);
    let mut comparable = cli;
    for row in comparable.as_array_mut().unwrap() {
        assert_eq!(row["terminal_presence"], true);
    }
    comparable[0]["terminal_presence"] = Value::Null;
    comparable[1]["terminal_presence"] = Value::Null;
    assert_eq!(comparable, web["runs"]);
}

pub(super) fn state(e: &Fixture) -> Value {
    serde_json::from_slice(&fs::read(e.root.join("state")).unwrap()).unwrap()
}

fn supervisor_pid(value: &Value) -> rustix::process::Pid {
    // Each supervisor leads its own process group. Group 1 would signal every process.
    let raw = i32::try_from(value.as_u64().unwrap()).unwrap();
    assert!(raw > 1);
    rustix::process::Pid::from_raw(raw).unwrap()
}

pub(super) struct Children<'a>(pub &'a Fixture);
impl Drop for Children<'_> {
    fn drop(&mut self) {
        if let Some(pids) = state(self.0)["pids"].as_array() {
            for pid in pids {
                let _ = rustix::process::kill_process_group(
                    supervisor_pid(pid),
                    rustix::process::Signal::KILL,
                );
            }
        }
    }
}

fn rex_preview(e: &Fixture, token: &str, issue: &str, name: &str, decision: &str) -> Value {
    let destination = json!({"profile":"rex"});
    let data = post(
        e,
        token,
        "run-preview",
        &json!({"issue":issue,"destination":destination}),
        200,
    );
    assert_eq!(data["destination"], destination);
    assert_eq!(
        data["rex_session"],
        json!({"name":name,"decision":decision})
    );
    json!({"launch":{"issue":issue,"destination":destination,"approval":data["approval"]}})
}

#[test]
fn dashboard_creates_project_sessions_and_adds_distinct_tabs() {
    let e = fixture();
    let _children = Children(&e);
    let primary = e.root.join("primary");
    e.create(&primary, ".", "Another primary issue", &["--id", "00002"]);
    let other = e.init("other", "main");
    e.create(&other, ".", "Other project", &["--id", "00003"]);
    for id in ["00004", "00005"] {
        e.trk(
            &e.root,
            &[
                "create",
                "Independent research",
                "--id",
                id,
                "--field",
                "question=What next?",
                "--field",
                "scope=Review options.",
            ],
        );
    }
    let mut initial = state(&e);
    // Similar names are not exact matches; the first launch must create "primary".
    initial["session_targets"][0]["label"] = json!("Primary");
    fs::write(e.root.join("state"), initial.to_string()).unwrap();
    let (_server, token) = server(&e);
    let first = rex_preview(&e, &token, ISSUE, "primary", "create");
    let stale = rex_preview(&e, &token, "00002", "primary", "create");
    assert_eq!(state(&e)["sessions"], json!([]));
    assert_eq!(state(&e)["windows"], json!([]));
    assert_eq!(local(&e, "issues/00001")["state"], "open");
    let request = key();
    let first_run = std::thread::scope(|scope| {
        let concurrent = scope.spawn(|| action(&e, &token, &request, &first, 200));
        let result = action(&e, &token, &request, &first, 200);
        assert_eq!(concurrent.join().unwrap(), result);
        result
    });
    assert_eq!(
        action(&e, &token, &key(), &stale, 409)["error"]["code"],
        "stale_issue"
    );
    let second = rex_preview(&e, &token, "00002", "primary", "reuse");
    let second_run = action(&e, &token, &key(), &second, 200);
    assert_ne!(first_run["terminal"], second_run["terminal"]);
    for (issue, name, decision) in [
        ("00003", "other", "create"),
        ("00004", "trk-independent", "create"),
        ("00005", "trk-independent", "reuse"),
    ] {
        let launch = rex_preview(&e, &token, issue, name, decision);
        action(&e, &token, &key(), &launch, 200);
    }
    let final_state = state(&e);
    let sessions = final_state["sessions"].as_array().unwrap();
    assert_eq!(
        sessions
            .iter()
            .map(|s| s["payload"]["label"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["primary", "other", "trk-independent"]
    );
    let windows = final_state["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 5);
    assert_eq!(final_state["pids"].as_array().unwrap().len(), 5);
    for (index, session) in [0, 0, 1, 2, 2].into_iter().enumerate() {
        assert_eq!(
            windows[index]["payload"]["session_id"],
            sessions[session]["id"]
        );
        assert!(
            windows[index]["label"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{:05} · ", index + 1))
        );
    }
    let pinned = &runs(&e, &token)["runs"][0]["rex"];
    assert_eq!(pinned["session_id"], sessions[0]["id"]);
    assert_eq!(pinned["window_id"], windows[0]["reply"]["window_id"]);
    assert_eq!(pinned["block_id"], first_run["terminal"]);
}

#[test]
fn dashboard_refuses_duplicate_rex_labels_and_same_named_checkouts() {
    let e = fixture();
    let (_server, token) = server(&e);
    let mut duplicate = state(&e);
    duplicate["session_targets"].as_array_mut().unwrap().push(json!({
        "kind":"session", "session_id":"session:cccccccc-cccc-4ccc-8ccc-cccccccccccc", "label":"primary"
    }));
    fs::write(e.root.join("state"), duplicate.to_string()).unwrap();
    let preview = |issue| {
        post(
            &e,
            &token,
            "run-preview",
            &json!({"issue":issue,"destination":{"profile":"rex"}}),
            400,
        )
    };
    assert_eq!(preview(ISSUE)["error"]["code"], "ambiguous_reference");
    let mut unique = state(&e);
    unique["session_targets"].as_array_mut().unwrap().pop();
    fs::write(e.root.join("state"), unique.to_string()).unwrap();
    let approved = rex_preview(&e, &token, ISSUE, "primary", "reuse");
    let other = e.init("elsewhere/primary", "main");
    e.create(&other, ".", "Same name, different repo", &["--id", "00002"]);
    let reserved = e.init("trk-independent", "main");
    e.create(&reserved, ".", "Reserved name", &["--id", "00003"]);
    assert_eq!(
        action(&e, &token, &key(), &approved, 400)["error"]["code"],
        "ambiguous_reference"
    );
    for issue in [ISSUE, "00002", "00003"] {
        assert_eq!(preview(issue)["error"]["code"], "ambiguous_reference");
    }
    assert_eq!(state(&e)["sessions"], json!([]));
    assert_eq!(state(&e)["windows"], json!([]));
    assert_eq!(local(&e, "issues/00001")["state"], "open");
}

#[test]
fn lost_empty_session_reply_never_starts_a_harness_and_can_be_reviewed_again() {
    let e = fixture();
    let _children = Children(&e);
    let mut initial = state(&e);
    initial["session_targets"] = json!([]);
    fs::write(e.root.join("state"), initial.to_string()).unwrap();
    let (_server, token) = server(&e);
    let launch = rex_preview(&e, &token, ISSUE, "primary", "create");
    fs::write(e.root.join("mode"), "lost-session-reply").unwrap();
    let request = key();
    action(&e, &token, &request, &launch, 422);
    assert_eq!(
        action(&e, &token, &request, &launch, 409)["error"]["code"],
        "outcome_unknown"
    );
    assert_eq!(local(&e, "issues/00001")["state"], "open");
    assert_eq!(state(&e)["windows"], json!([]));
    let reuse = rex_preview(&e, &token, ISSUE, "primary", "reuse");
    action(&e, &token, &key(), &reuse, 200);
    assert_eq!(state(&e)["sessions"].as_array().unwrap().len(), 1);
    assert_eq!(state(&e)["windows"].as_array().unwrap().len(), 1);
}

#[test]
fn explicit_legacy_profiles_never_fall_through_or_attach_and_receipts_survive_restart() {
    for (profile, terminal) in [("tmux", "$47"), ("hc", "hc/42"), ("herdr", "herdr/41")] {
        let e = fixture();
        let (first, token) = server(&e);
        let launch = preview(&e, &token, &json!({"profile":profile}));
        let id = key();
        let receipt = action(&e, &token, &id, &launch, 200);
        assert_eq!(receipt["launcher"], profile);
        assert_eq!(receipt["terminal"], terminal);
        assert_eq!(local(&e, "issues/00001")["claim"]["on_behalf_of"], OWNER);
        drop(first);
        let (_second, token) = server(&e);
        assert_eq!(receipt, action(&e, &token, &id, &launch, 200));
        assert_eq!(
            fs::read_to_string(e.root.join("starts")).unwrap(),
            "start\n"
        );
        let run = &receipt["run_id"];
        assert_eq!(runs(&e, &token)["current"]["run_id"], *run);
        assert_eq!(local(&e, "sessions")[0]["diagnostics"]["id"], *run);
        let send =
            json!({"send":{"issue":ISSUE,"run_id":run,"generation":1,"message":"Steer once"}});
        action(&e, &token, &id, &send, 409);
        let send_id = key();
        for _ in 0..2 {
            let delivery = action(&e, &token, &send_id, &send, 200);
            assert_eq!(delivery, json!({"run_id":run,"delivered":true}));
        }
        let messages = fs::read_to_string(e.root.join("messages")).unwrap();
        assert_eq!(messages.matches("Steer once").count(), 1);
        assert!(
            messages.contains("[trk-delivery source=trk-send actor=\"human:owner@example.org\"]")
        );
        if profile != "tmux" {
            assert!(messages.contains(terminal));
        }
        // Steering must not depend on a browser terminal or a focus route.
        let claim = &local(&e, "issues/00001")["claim"];
        let wait = e
            .cli(&e.root)
            .env("TRK_ACTOR", claim["actor"].as_str().unwrap())
            .env("TRK_RUN_ID", run.as_str().unwrap())
            .args(["wait", ISSUE, "--reason", "Choose a route"])
            .output()
            .unwrap();
        assert!(wait.status.success(), "{wait:?}");
        let wait_id = runs(&e, &token)["current"]["wait_id"].clone();
        let resume = json!({"resume":{"issue":ISSUE,"run_id":run,"generation":1,
            "message":"Continue here","wait_id":wait_id}});
        if profile == "hc" {
            // The stock hc profile has send but no liveness probe.
            action(&e, &token, &key(), &resume, 409);
            assert_eq!(runs(&e, &token)["current"]["wait_id"], wait_id);
        } else {
            action(&e, &token, &key(), &resume, 200);
            assert_eq!(runs(&e, &token)["current"]["generation"], 2);
            let messages = fs::read_to_string(e.root.join("messages")).unwrap();
            assert_eq!(messages.matches("source=human-resume").count(), 1);
        }
    }
}

#[test]
fn readers_cannot_probe_launchers_or_submit_session_actions() {
    let e = Fixture::new();
    fs::write(
        e.root.join("tracker/config.toml"),
        "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n",
    )
    .unwrap();
    let (_server, origin) = serve(&e);
    let reader = exchange(&e, &origin, &origin, &code(&e, &origin), 200);
    let reader = reader["token"].as_str().unwrap();
    terminal::reader(&e, &origin, reader);
    assert_eq!(
        request(&mut curl(&e, &origin, "session"), reader, 200)["kind"],
        "reader"
    );
    request(
        curl(&e, &origin, "session/activity").args([
            "-X",
            "POST",
            "-H",
            &format!("Origin: {origin}"),
        ]),
        reader,
        204,
    );
    for path in ["sessions", "issues/00001/runs", "issues/00001/gates"] {
        request(&mut curl(&e, &origin, path), reader, 403);
    }
    for path in ["run-preview", "session-actions"] {
        request(
            curl(&e, &origin, path)
                .args(["-H", &format!("Origin: {origin}")])
                .args(json_body("{}")),
            reader,
            403,
        );
    }
}

// One-shot worker: the second run occupies the only slot while the first
// awaits a human decision. Neither queue nor worker supervision is enabled.
pub(in crate::server) fn full_worker() -> (Fixture, Store) {
    let e = setup();
    automation::configure(
        &e,
        r#"
[workers.review]
query = 'type=change'
slots = 1
[launcher]
use = ['fixture']
send_delay = 0
[launcher.profiles.fixture]
start = ['/bin/sh', '-c', 'exit 1']
exists = ['/bin/sh', '-c', 'exit 0']
send = ['/bin/sh', '-c', 'test "$1" = fixture-00001', 'send', '{name}', '{text}']
"#,
    );
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    for (actor, id) in [(AGENT, ISSUE), ("agent:omp:running", "00002")] {
        store
            .write(actor, false, |c| {
                let attempt = c
                    .reserve_worker(
                        "review",
                        1,
                        id,
                        ClaimOpts {
                            terminal: Some(format!("fixture-{id}")),
                            host: trk_core::system::hostname().map(str::to_owned),
                            launcher: Some("fixture".into()),
                            ..Default::default()
                        },
                    )?
                    .unwrap();
                c.worker_phase(&attempt.id, "launching")?;
                c.worker_phase(&attempt.id, "started")?;
                if id == ISSUE {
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
    (e, store)
}

#[test]
fn standalone_chat_resume_preview_does_not_start_the_listener() {
    let (e, store) = full_worker();
    let status = || e.trk(&e.root, &["server", "status"]);
    let offline = status();
    assert_eq!(offline["running"], false);
    // Exercise the standalone tracking executor: the public resume command
    // submits only committed writes, but this protocol also accepts previews.
    let preview = json!([
        offline["protocol"], offline["binary"], null, {"actor": AGENT},
        {"write": {"key": key(), "dry_run": true,
            "change": {"chat_reply": {"id": ISSUE, "message": "Continue after review"}}}}
    ]);
    let mut child = e
        .cli(&e.root)
        .args(["server", "request"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    serde_json::to_writer(child.stdin.take().unwrap(), &preview).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let reply = envelope(&out);
    assert_eq!(reply["Ok"]["outcome"], "queued", "{reply}");
    assert!(store.read(None, |c| c.resumption(ISSUE)).unwrap().is_none());
    assert_eq!(status()["running"], false);
}

fn configure_ticket_gate(home: &std::path::Path) {
    let config = home.join("config.toml");
    let mut text = fs::read_to_string(&config).unwrap();
    text.push_str(
        r#"
[bindings.landing]
"std.workflows.repository_change" = "landings.review"
[landings.review]
kind = "external_review"
description = "Review a tracked change"
gate = "gates.ship"
[gates.ship]
purpose = "completion"
description = "Observe ticket"
completion_policy = "ticket_status"
permissions = ["tickets:read"]
parameters.ticket = { type = "string", required = true, description = "Ticket key" }
display = { fields = [], link_hosts = [] }
receipt = { bindings = ["wait_id","revision","repository","base","head"], evidence = { shipped = "string" }, attestations = ["tickets:read"] }
[gates.ship.handler]
kind = "executable"
protocol = "gate-v1"
argv = ["./tickets"]
resolver = { args = ["inspect"], capability = "tickets:read" }
brokers."tickets:read".argv = ["./tickets", "observe"]
"#,
    );
    fs::write(config, text).unwrap();
}

#[test]
fn gate_resolution_leaves_dashboard_responsive_and_rechecks_the_wait_revision() {
    let e = fixture();
    let home = e.root.join("tracker");
    configure_ticket_gate(&home);
    let handler = home.join("tickets");
    fs::write(
        &handler,
        r"#!/usr/bin/env python3
import json, pathlib, sys, time
r = json.load(sys.stdin)
assert sys.argv[1:] == ['inspect'] and r['operation'] == 'admit'
pathlib.Path('resolving').touch()
deadline = time.monotonic() + 7
while not pathlib.Path('continue').exists():
    assert time.monotonic() < deadline
    time.sleep(0.01)
print(json.dumps(dict(protocol='resolve-v1', branch=r['branch'], base=r['base'],
    source_repository='team/service', destination_repository='team/service', provider={})))
",
    )
    .unwrap();
    fs::set_permissions(handler, fs::Permissions::from_mode(0o755)).unwrap();
    let (_server, owner) = server(&e);
    let destination = json!({"profile":"tmux"});
    let preview = post(
        &e,
        &owner,
        "run-preview",
        &json!({"issue":ISSUE,"destination":destination}),
        200,
    );
    let launch =
        json!({"launch":{"issue":ISSUE,"destination":destination,"approval":preview["approval"]}});
    let run = action(&e, &owner, &key(), &launch, 200);
    let delegated = operation(
        &e,
        &owner,
        &key(),
        &json!({"delegate":{"run_id":run["run_id"],"generation":1}}),
        200,
    );
    let agent = delegated["token"].as_str().unwrap();
    let revision = local(&e, "issues/00001")["revision"].take();
    let mut wait = json!({"wait":{"issue":ISSUE,"revision":revision,"reason":"Observe ticket",
        "gate":"ship","params":{"ticket":"A"}}});
    let resolving = home.join("resolving");
    action(&e, &owner, &key(), &wait, 403);
    assert!(!resolving.exists());
    let id = key();
    let stale_submission = |request: &Value, code: &str, invalidate: &dyn Fn()| {
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| action(&e, agent, &id, request, 409));
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while !resolving.exists() {
                assert!(!pending.is_finished() && std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(local(&e, "dashboard")["issues"][0]["id"], ISSUE);
            invalidate();
            fs::write(home.join("continue"), "").unwrap();
            assert_eq!(pending.join().unwrap()["error"]["code"], code);
            fs::remove_file(&resolving).unwrap();
        });
    };
    stale_submission(&wait, "stale_issue", &|| {
        operation(
            &e,
            &owner,
            &key(),
            &json!({"note":{"issue":ISSUE,"body":"Reconsider this wait"}}),
            200,
        );
    });
    let issue = local(&e, "issues/00001");
    assert_eq!(issue["claim"]["run_id"], run["run_id"]);
    wait["wait"]["revision"] = issue["revision"].clone();
    fs::remove_file(home.join("continue")).unwrap();
    let config = home.join("config.toml");
    let original = fs::read_to_string(&config).unwrap();
    stale_submission(&wait, "stale_catalog", &|| {
        fs::write(&config, original.replace("ticket_status", "revoked_policy")).unwrap();
    });
    assert_eq!(local(&e, "issues/00001")["claim"]["run_id"], run["run_id"]);
    fs::write(&config, original).unwrap();
    action(&e, agent, &id, &wait, 200);
    // Waiting revoked the delegated token. Only the authorized owner can
    // replace the wait and replay that replacement after policy loss.
    let replacement = key();
    wait["wait"]["revision"] = local(&e, "issues/00001")["revision"].take();
    wait["wait"]["reason"] = json!("Updated observation");
    let receipt = action(&e, &owner, &replacement, &wait, 200);
    fs::remove_file(home.join("tickets")).unwrap();
    assert_eq!(action(&e, &owner, &replacement, &wait, 200), receipt);
    assert_eq!(
        local(&e, "issues/00001")["waiting"]["inputs"]["ticket"],
        "A"
    );
}

#[test]
fn adopted_launch_resolution_leaves_reader_responsive_and_rejects_stale_work() {
    let e = fixture();
    let home = e.root.join("tracker");
    configure_ticket_gate(&home);
    let handler = home.join("tickets");
    fs::write(
        &handler,
        r"#!/usr/bin/env python3
import json, pathlib, sys, time
r = json.load(sys.stdin)
assert sys.argv[1:] == ['inspect'] and r['operation'] == 'adopt'
if pathlib.Path('pause').exists():
    pathlib.Path('resolving').touch()
    deadline = time.monotonic() + 7
    while pathlib.Path('pause').exists():
        assert time.monotonic() < deadline
        time.sleep(0.01)
print(json.dumps(dict(protocol='resolve-v1', branch=r['branch'], base=r['base'],
    source_repository='team/service', destination_repository='team/service', provider={})))
",
    )
    .unwrap();
    fs::set_permissions(handler, fs::Permissions::from_mode(0o755)).unwrap();
    e.git(&e.root.join("primary"), &["branch", "existing"]);
    e.trk(
        &e.root,
        &["adopt", ISSUE, "--branch", "existing", "--base", "main"],
    );
    let (_server, owner) = server(&e);
    let preview = json!({"issue":ISSUE,"destination":{"profile":"tmux"}});
    let approve = || {
        let reviewed = post(&e, &owner, "run-preview", &preview, 200);
        json!({"launch":{"issue":ISSUE,"destination":preview["destination"],
            "approval":reviewed["approval"]}})
    };
    let pause = home.join("pause");
    let resolving = home.join("resolving");
    for launch in [false, true] {
        let request = launch.then(approve);
        fs::write(&pause, "").unwrap();
        std::thread::scope(|scope| {
            let pending = scope.spawn(|| match &request {
                None => post(&e, &owner, "run-preview", &preview, 409),
                Some(body) => action(&e, &owner, &key(), body, 409),
            });
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(4);
            while !resolving.exists() {
                assert!(!pending.is_finished() && std::time::Instant::now() < deadline);
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(local(&e, "dashboard")["issues"][0]["id"], ISSUE);
            operation(
                &e,
                &owner,
                &key(),
                &json!({"note":{"issue":ISSUE,"body":"Update while resolving"}}),
                200,
            );
            fs::remove_file(&pause).unwrap();
            assert_eq!(pending.join().unwrap()["error"]["code"], "stale_issue");
        });
        fs::remove_file(&resolving).unwrap();
        assert_eq!(local(&e, "issues/00001")["state"], "open");
        assert_eq!(runs(&e, &owner)["runs"], json!([]));
        assert!(!e.root.join("starts").exists());
    }
    let launch = approve();
    let id = key();
    let receipt = action(&e, &owner, &id, &launch, 200);
    assert_eq!(action(&e, &owner, &id, &launch, 200), receipt);
    assert_eq!(
        fs::read_to_string(e.root.join("starts")).unwrap(),
        "start\n"
    );
}

#[test]
fn browser_launch_rechecks_the_resolved_checkout_and_executable_after_probes() {
    let e = fixture();
    let home = e.root.join("tracker");
    configure_ticket_gate(&home);
    let handler = home.join("tickets");
    let script = r"#!/usr/bin/env python3
import json, pathlib, subprocess, sys
r = json.load(sys.stdin)
assert r['operation'] == 'adopt' and r['reference'] == 'ticket:A'
with pathlib.Path('lookups').open('a') as log: log.write('lookup\n')
head = subprocess.check_output(['git', '-C', r['primary_worktree'], 'rev-parse', 'existing'], text=True).strip()
print(json.dumps(dict(protocol='resolve-v1', branch='existing', base='main', head_oid=head,
    source_repository='team/service', destination_repository='team/delivery', provider={},
    target=dict(id='A', reference='ticket:A', label='Ticket A', state='ready', inputs={'ticket':'A'}))))
";
    fs::write(&handler, script).unwrap();
    fs::set_permissions(&handler, fs::Permissions::from_mode(0o755)).unwrap();
    e.git(&e.root.join("primary"), &["branch", "existing"]);
    let adoption = e.trk(&e.root, &["adopt", ISSUE, "--target", "ticket:A"]);
    let worktree = Path::new(adoption["binding"]["worktree"].as_str().unwrap());
    let probe = e.root.join("tools/tmux");
    // The approved availability probe runs after background resolution but
    // before the claim. Mutate one local input at that exact boundary.
    let original = fs::read_to_string(&probe).unwrap();
    fs::write(&probe, original.replace("-V) echo fixture ;;", r#"-V)
    path=$(cat path)
    case $(cat drift) in
      dirty) touch "$path/untracked" ;;
      commit) git -C "$path" -c user.name=Fixture -c user.email=fixture@example.com commit -q --allow-empty -m advanced ;;
      resolver) echo '# changed' >> tracker/tickets ;;
      replace) mv "$path" "$path.old"; cp -R "$path.old" "$path" ;;
    esac
    echo fixture ;;"#)).unwrap();
    fs::write(e.root.join("path"), worktree.to_str().unwrap()).unwrap();
    let (_server, owner) = server(&e);
    let request = json!({"issue":ISSUE,"destination":{"profile":"tmux"}});
    for drift in ["dirty", "commit", "resolver", "replace"] {
        let preview = post(&e, &owner, "run-preview", &request, 200);
        let launch = json!({"launch":{"issue":ISSUE,"destination":request["destination"],"approval":preview["approval"]}});
        fs::write(e.root.join("drift"), drift).unwrap();
        fs::write(home.join("lookups"), "").unwrap();
        let error = action(&e, &owner, &key(), &launch, 409);
        assert_eq!(error["error"]["code"], "stale_issue", "{drift}: {error}");
        assert_eq!(
            fs::read_to_string(home.join("lookups")).unwrap(),
            "lookup\n"
        );
        assert_eq!(local(&e, "issues/00001")["state"], "open");
        assert_eq!(runs(&e, &owner)["runs"], json!([]));
        assert!(!e.root.join("starts").exists());
        match drift {
            "dirty" => fs::remove_file(worktree.join("untracked")).unwrap(),
            "resolver" => fs::write(&handler, script).unwrap(),
            // The next resolution must validate the new commit, not the
            // historical adoption head. Leave the replacement case last.
            _ => {}
        }
    }
}

#[test]
fn wait_is_generation_bound_and_only_a_human_may_resume_the_exact_accepted_wait() {
    let e = fixture();
    let (_server, owner) = server(&e);
    let launch = preview(&e, &owner, &json!({"profile":"tmux"}));
    let started = action(&e, &owner, &key(), &launch, 200);
    let run = &started["run_id"];
    let delegated = operation(
        &e,
        &owner,
        &key(),
        &json!({"delegate":{"run_id":run,"generation":1}}),
        200,
    );
    let agent = delegated["token"].as_str().unwrap();
    action(&e, agent, &key(), &launch, 403);
    post(&e, agent, "run-preview", &json!({"issue":ISSUE}), 403);
    assert_eq!(runs(&e, agent)["can_wait"], true);
    assert_eq!(runs(&e, &owner)["can_wait"], false);
    let gates = local(&e, "issues/00001/gates");
    assert!(
        gates["gates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g["name"] == "timer")
    );
    let revision = local(&e, "issues/00001")["revision"].take();
    let wait = json!({"wait":{"issue":ISSUE, "revision":revision, "reason":"Check after cooldown", "gate":"timer", "params":{"after":"20m"}, "on_pass":"wake"}});
    action(&e, &owner, &key(), &wait, 403);
    let mut forged = wait.clone();
    forged["wait"]["context"] = json!({"branch":"other"});
    action(&e, agent, &key(), &forged, 422);
    action(&e, agent, &key(), &wait, 200);
    let history = runs(&e, &owner);
    let accepted = &history["runs"][0]["waiting"];
    assert_eq!(accepted["kind"], "gated");
    let mut resume = json!({"resume":{"issue":ISSUE, "run_id":run, "generation":1,"wait_id":accepted["wait_id"], "message":"Continue"}});
    action(&e, agent, &key(), &resume, 403);
    let mut chat = resume.clone();
    chat["resume"]["chat_reply"] = true.into();
    action(&e, &owner, &key(), &chat, 422);
    let send =
        json!({"send":{"issue":ISSUE,"run_id":run,"generation":1,"message":"Not authorization"}});
    action(&e, &owner, &key(), &send, 200);
    let detail = local(&e, "issues/00001");
    assert_eq!(detail["waiting"]["wait_id"], accepted["wait_id"]);
    assert_eq!(detail["waiting"]["context"], accepted["context"]);
    let manual = json!({"wait":{"issue":ISSUE, "revision":detail["revision"], "reason":"Need human decision"}});
    let id = key();
    action(&e, &owner, &id, &manual, 200);
    action(&e, &owner, &id, &manual, 200);
    action(&e, &owner, &key(), &manual, 409);
    action(&e, &owner, &key(), &resume, 403);
    let waiting = runs(&e, &owner);
    assert_ne!(waiting["current"]["wait_id"], accepted["wait_id"]);
    resume["resume"]["wait_id"] = waiting["current"]["wait_id"].clone();
    let resume_id = key();
    for _ in 0..2 {
        assert_eq!(
            action(&e, &owner, &resume_id, &resume, 200)["delivered"],
            true
        );
    }
    assert_eq!(runs(&e, &owner)["current"]["generation"], 2);
    action(&e, &owner, &key(), &send, 403);
    action(&e, agent, &key(), &wait, 403);
    let messages = fs::read_to_string(e.root.join("messages")).unwrap();
    assert_eq!(messages.matches("source=human-resume").count(), 1);
    assert_eq!(messages.matches("Not authorization").count(), 1);
}

#[test]
fn launch_message_is_reviewed_literal_and_delivered_only_once() {
    let e = fixture();
    let _children = Children(&e);
    let blank_issue = "00002";
    e.create(
        &e.root.join("primary"),
        ".",
        "Blank message",
        &["--id", blank_issue],
    );
    let (_server, token) = server(&e);
    let destination = json!({"profile":"rex"});
    let note = "  First line: {{ issue.title }}\nSecond: {% include \"missing.j2\" %}  \n";
    let review = post(
        &e,
        &token,
        "run-preview",
        &json!({"issue":ISSUE,"destination":destination,"note":note}),
        200,
    );
    let mut launch = json!({"launch":{
        "issue":ISSUE,"destination":destination,"approval":review["approval"],"note":"Changed"
    }});
    assert_eq!(
        action(&e, &token, &key(), &launch, 409)["error"]["code"],
        "stale_issue"
    );
    assert_eq!(state(&e)["windows"], json!([]));

    launch["launch"]["note"] = note.into();
    let id = key();
    let started = action(&e, &token, &id, &launch, 200);
    assert_eq!(action(&e, &token, &id, &launch, 200), started);
    launch["launch"]["note"] = "Changed".into();
    action(&e, &token, &id, &launch, 409);

    // A blank note is equivalent to an omitted note, including for approval.
    let mut blank = rex_preview(&e, &token, blank_issue, "primary", "reuse");
    blank["launch"]["note"] = " \n\t ".into();
    action(&e, &token, &key(), &blank, 200);

    let now = state(&e);
    let windows = now["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    let prompt = |index: usize| {
        windows[index]["payload"]["layout"]["block"]["options"]["command"]
            .as_array()
            .unwrap()
            .last()
            .unwrap()
            .as_str()
            .unwrap()
    };
    assert!(prompt(0).ends_with(&format!("\n\n## One-time prompt note\n\n{note}")));
    assert_eq!(prompt(0).matches(note).count(), 1);
    assert!(prompt(1).contains("Blank message"));
    assert!(!prompt(1).contains("One-time prompt note"));
    assert!(now.get("terminal_inputs").is_none());
    assert_eq!(local(&e, "issues/00001")["notes"], json!([]));
}

#[test]
fn invalid_launch_message_transport_is_rejected_before_approval_or_claim() {
    let e = fixture();
    let (_server, token) = server(&e);
    let destination = json!({"profile":"tmux"});
    // These messages fit the HTTP body limit. Apostrophes expand in the actual shell argument.
    for note in ["'".repeat(40_000), "before\0after".to_owned()] {
        let response = post(
            &e,
            &token,
            "run-preview",
            &json!({"issue":ISSUE,"destination":destination,"note":note}),
            422,
        );
        assert_eq!(response["error"]["code"], "invalid_field");
    }
    let ready = post(
        &e,
        &token,
        "run-preview",
        &json!({"issue":ISSUE,"destination":destination,"note":"a".repeat(40_000)}),
        200,
    );
    assert!(ready["approval"].is_string());
    assert_eq!(local(&e, "issues/00001")["state"], "open");
    assert_eq!(runs(&e, &token)["runs"], json!([]));
    assert!(!e.root.join("starts").exists());
}

#[test]
fn send_mode_launch_message_binds_approval_and_sends_only_the_initial_briefing() {
    let e = fixture();
    let _children = Children(&e);
    let mut manifest = fs::OpenOptions::new()
        .append(true)
        .open(e.root.join("tracker/config.toml"))
        .unwrap();
    std::io::Write::write_all(
        &mut manifest,
        br#"
[compute]
default = "compute.send"
[compute.profiles.send]
harness = "harnesses.omp"
[harnesses.omp]
command = "omp"
args = []
tool_policy = { unrestricted = [] }
briefing = "send"
"#,
    )
    .unwrap();
    let (_server, token) = server(&e);
    let destination = json!({"profile":"rex"});
    let note = "First {{ issue.title }}\nLast {% include \"missing.j2\" %}\n";
    let review = post(
        &e,
        &token,
        "run-preview",
        &json!({"issue":ISSUE,"destination":destination,"note":note}),
        200,
    );
    let mut launch = json!({"launch":{
        "issue":ISSUE,"destination":destination,"approval":review["approval"],"note":"Different"
    }});
    assert_eq!(
        action(&e, &token, &key(), &launch, 409)["error"]["code"],
        "stale_issue"
    );
    assert_eq!(state(&e)["windows"], json!([]));
    launch["launch"]["note"] = note.into();
    let id = key();
    let started = action(&e, &token, &id, &launch, 200);
    assert_eq!(action(&e, &token, &id, &launch, 200), started);
    let now = state(&e);
    let windows = now["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 1);
    assert!(
        !windows[0]["payload"]["layout"]["block"]["options"]["command"]
            .to_string()
            .contains("One-time prompt note")
    );
    let inputs = now["terminal_inputs"].as_array().unwrap();
    assert_eq!(inputs.len(), 2);
    assert_eq!(inputs[0]["operation"], "paste");
    let briefing = inputs[0]["text"].as_str().unwrap();
    assert!(briefing.starts_with("[trk-delivery source=briefing "));
    assert!(briefing.ends_with(&format!(
        "\n\n## One-time prompt note\n\n{note}\n[/trk-delivery]"
    )));
    assert_eq!(briefing.matches(note).count(), 1);
    assert_eq!(inputs[1]["key"], "enter");
    assert_eq!(local(&e, "issues/00001")["notes"], json!([]));
}

#[test]
fn missing_changed_and_stale_destinations_do_not_admit_or_fall_back() {
    let e = fixture();
    let (_server, token) = server(&e);
    let options = post(&e, &token, "run-preview", &json!({"issue":ISSUE}), 200);
    assert!(options.get("approval").is_none());
    assert!(
        options["profiles"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["name"] == "rex" && p["rex"] == true)
    );
    action(
        &e,
        &token,
        &key(),
        &json!({"launch":{"issue":ISSUE,"approval":"missing"}}),
        422,
    );
    for destination in [
        json!({"profile":"rex","label":"primary"}),
        json!({"profile":"rex","session_id":"session:abc"}),
        json!({"profile":"tmux","session_id":TARGET}),
        json!({"profile":"missing"}),
    ] {
        post(
            &e,
            &token,
            "run-preview",
            &json!({"issue":ISSUE,"destination":destination}),
            if destination["profile"] == "missing" {
                400
            } else {
                422
            },
        );
    }
    let launch = rex_preview(&e, &token, ISSUE, "primary", "reuse");
    fs::write(e.root.join("mode"), "wrong-instance").unwrap();
    action(&e, &token, &key(), &launch, 409);
    fs::write(e.root.join("mode"), "").unwrap();
    let mut gone = state(&e);
    gone["session_targets"] = json!([]);
    fs::write(e.root.join("state"), gone.to_string()).unwrap();
    action(&e, &token, &key(), &launch, 409);
    let legacy = preview(&e, &token, &json!({"profile":"tmux"}));
    let config = e.root.join("tracker/config.toml");
    fs::write(
        &config,
        fs::read_to_string(&config)
            .unwrap()
            .replace("verify = \"\"", "verify = 'exit 88'"),
    )
    .unwrap();
    action(&e, &token, &key(), &legacy, 409);
    assert_eq!(local(&e, "issues/00001")["state"], "open");
    assert_eq!(state(&e)["windows"], json!([]));
    assert!(!e.root.join("starts").exists());
}

#[test]
fn lost_rex_creation_reply_is_never_replayed() {
    let e = fixture();
    let (first, token) = server(&e);
    let launch = rex_preview(&e, &token, ISSUE, "primary", "reuse");
    fs::write(e.root.join("mode"), "lost-before-registration").unwrap();
    let id = key();
    assert_eq!(
        action(&e, &token, &id, &launch, 409)["error"]["code"],
        "outcome_unknown"
    );
    drop(first);
    let (_second, token) = server(&e);
    assert_eq!(
        action(&e, &token, &id, &launch, 409)["error"]["code"],
        "outcome_unknown"
    );
    action(&e, &token, &key(), &launch, 409);
    assert_eq!(state(&e)["windows"].as_array().unwrap().len(), 1);
    assert_eq!(local(&e, "issues/00001")["state"], "claimed");
    assert!(runs(&e, &token)["current"].is_null());
}

#[test]
fn project_rex_session_and_supervisor_survive_server_exit_and_caller_move() {
    let e = fixture();
    let _children = Children(&e);
    let (first, token) = server(&e);
    let launch = rex_preview(&e, &token, ISSUE, "primary", "reuse");
    let mut moved = state(&e);
    moved["caller_target"]["session_id"] = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee".into();
    fs::write(e.root.join("state"), moved.to_string()).unwrap();
    let started = action(&e, &token, &key(), &launch, 200);
    drop(first);
    let (_second, token) = server(&e);
    let history = runs(&e, &token);
    let run = &started["run_id"];
    assert_eq!(history["current"]["run_id"], *run);
    assert_eq!(history["runs"][0]["rex"]["session_id"], TARGET);
    assert_eq!(history["runs"][0]["terminal_presence"], true);
    assert!(history["runs"][0]["worker"].is_null());
    action(
        &e,
        &token,
        &key(),
        &json!({"focus":{"issue":ISSUE,"run_id":run,"generation":1}}),
        422,
    );
    action(
        &e,
        &token,
        &key(),
        &json!({"send":{"issue":ISSUE,"run_id":run,"generation":1,"message":"Still here"}}),
        200,
    );
    let now = state(&e);
    assert!(now.get("selected_session").is_none());
    assert!(now.get("focused_block").is_none());
    assert_eq!(now["terminal_inputs"][0]["session_id"], TARGET);
    assert_eq!(now["terminal_inputs"][0]["block_id"], started["terminal"]);
    assert_eq!(now["terminal_inputs"][1]["key"], "enter");
    assert_eq!(now["windows"].as_array().unwrap().len(), 1);
    assert!(!now["requests"].to_string().contains(CALLER));
    rustix::process::test_kill_process(supervisor_pid(&now["pids"][0])).unwrap();
}
