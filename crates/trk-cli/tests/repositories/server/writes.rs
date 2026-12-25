use std::io::Write;
use std::net::TcpStream;

use trk_core::Store;
use trk_core::ops::{ClaimOpts, WaitOpts};
use uuid::Uuid;

use super::*;

#[path = "automation.rs"]
mod automation;
#[path = "issues.rs"]
mod issues;
#[path = "scheduler.rs"]
mod scheduler;
#[path = "sessions.rs"]
pub(super) mod sessions;

const SOCKET: &str = "http://localhost";
const AGENT: &str = "agent:omp:managed";
pub(super) const OWNER: &str = "human:owner@example.org";

pub(super) fn setup() -> Fixture {
    let e = Fixture::new();
    fs::write(
        e.root.join("tracker/config.toml"),
        r#"schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[user]
email = "owner@example.org"
"#,
    )
    .unwrap();
    let repo = e.init("one", "main");
    e.create(&repo, ".", "Assigned", &["--id", "00001"]);
    let other = e.init("two", "main");
    e.create(&other, ".", "Unrelated", &["--id", "00002"]);
    e
}

pub(super) fn managed(e: &Fixture) -> (Store, String) {
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let run = store
        .write(AGENT, false, |c| {
            let claim = c.claim(
                "00001",
                ClaimOpts {
                    agent: Some("implementer".into()),
                    terminal: Some("fixture".into()),
                    ..Default::default()
                },
            )?;
            let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
            c.run_phase(&run.id, "launching")?;
            c.run_phase(&run.id, "started")?;
            Ok(run.id)
        })
        .unwrap();
    (store, run.into())
}

fn key() -> String {
    Uuid::new_v4().to_string()
}

fn human(e: &Fixture, origin: &str) -> String {
    exchange(e, origin, origin, &code(e, origin), 200)["token"]
        .as_str()
        .unwrap()
        .into()
}

// Keep Authorization off process command lines and out of assertion diagnostics.
pub(super) fn request(cmd: &mut Command, token: &str, status: u16) -> Value {
    let mut child = cmd
        .args(["-H", "@-", "-w", "\n%{http_code}"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "Authorization: Bearer {token}").unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    let raw = String::from_utf8(out.stdout).unwrap();
    let (body, actual) = raw.rsplit_once('\n').unwrap();
    assert_eq!(actual, status.to_string());
    assert!(!body.contains(token));
    if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(body).unwrap()
    }
}

fn operation(e: &Fixture, token: &str, id: &str, op: &Value, status: u16) -> Value {
    request(
        curl(e, SOCKET, "operations")
            .args(["-H", &format!("Idempotency-Key: {id}")])
            .args(json_body(&op.to_string())),
        token,
        status,
    )
}

#[test]
fn managed_scope_is_revalidated_across_wait_wake_and_revocation() {
    let e = setup();
    let (mut store, run) = managed(&e);
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let grant = key();
    let delegate = json!({"delegate":{"run_id":run,"generation":1}});
    let issued = operation(&e, &owner, &grant, &delegate, 200);
    let agent = issued["token"].as_str().unwrap();
    let identity = request(&mut curl(&e, SOCKET, "session"), agent, 200);
    assert_eq!(identity["actor"], AGENT);
    assert_eq!(identity["role"], "implementer");
    assert_eq!(identity["issue"], "00001");
    assert_eq!(identity["generation"], 1);
    assert_eq!(
        request(&mut curl(&e, &origin, "session"), &owner, 200)["actor"],
        OWNER
    );
    assert_eq!(
        operation(&e, &owner, &grant, &delegate, 409)["error"]["code"],
        "outcome_unknown"
    );
    operation(&e, agent, &key(), &delegate, 403);
    let epic = json!({"create_epic":{"name":"web","description":"Console"}});
    operation(&e, agent, &key(), &epic, 403);
    operation(&e, &owner, &key(), &epic, 200);
    assert_eq!(e.trk(&e.root, &["epic", "list"])[0]["created_by"], OWNER);
    for op in [
        json!({"edit_epic":{"name":"web","revision":"unused","new_name":"other","description":""}}),
        json!({"archive_epic":{"name":"web","revision":"unused"}}),
    ] {
        operation(&e, agent, &key(), &op, 403);
    }
    operation(&e, agent, &key(), &json!({"renew":{"issue":"00002"}}), 403);
    let claim = json!({"claim":{"issue":"00002","revision":local(&e, "issues/00002")["revision"]}});
    operation(&e, agent, &key(), &claim, 403);
    issues::post(&e, agent, "preview", &claim, 403);
    issues::post(&e, agent, "catalog", &json!({}), 403);
    operation(&e, agent, &key(), &json!({"renew":{"issue":"00001"}}), 200);
    let note = json!({"note":{"issue":"00002","body":"Across repositories"}});
    let id = key();
    operation(&e, agent, &id, &note, 200);
    assert_eq!(
        operation(&e, &owner, &id, &note, 409)["error"]["code"],
        "request_id_conflict"
    );
    let log = e.trk(&e.root, &["log", "00002"]);
    assert_eq!(log.as_array().unwrap().last().unwrap()["actor"], AGENT);
    let preview = e.trk(
        &e.root,
        &[
            "agent",
            "preview",
            "std.agents.implementer",
            "--issue",
            "00002",
        ],
    );
    for data in [
        log,
        preview,
        local(&e, "activity"),
        local(&e, "openapi.json"),
        local(&e, "dashboard"),
    ] {
        let text = data.to_string();
        assert!(!text.contains(agent) && !text.contains(&owner));
    }
    store
        .write(AGENT, false, |c| {
            c.wait(
                "00001",
                WaitOpts {
                    reason: Some("Need input".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    operation(&e, agent, &key(), &note, 403);
    store
        .write(AGENT, false, |c| c.resume_chat("00001", "Proceed"))
        .unwrap();
    request(&mut curl(&e, &origin, "dashboard"), agent, 403);
    operation(&e, agent, &id, &note, 403);
    operation(&e, &owner, &key(), &delegate, 403);
    let fresh_id = key();
    let fresh = operation(
        &e,
        &owner,
        &fresh_id,
        &json!({"delegate":{"run_id":run,"generation":2}}),
        200,
    );
    let fresh = fresh["token"].as_str().unwrap();
    request(
        curl(&e, &origin, "session/activity").args([
            "-X",
            "POST",
            "-H",
            &format!("Origin: {origin}"),
        ]),
        fresh,
        403,
    );
    operation(&e, fresh, &id, &note, 409);
    operation(&e, fresh, &key(), &note, 200);
    let revoke = format!("agent-sessions/{fresh_id}");
    request(curl(&e, SOCKET, &revoke).args(["-X", "DELETE"]), fresh, 403);
    request(
        curl(&e, SOCKET, &revoke).args(["-X", "DELETE"]),
        &owner,
        204,
    );
    operation(&e, fresh, &key(), &note, 401);
    request(&mut curl(&e, SOCKET, "session"), &owner, 200);
    for file in ["tracker/trk.db", "tracker/trk.db-wal"] {
        let bytes = fs::read(e.root.join(file)).unwrap();
        for secret in [owner.as_str(), agent, fresh] {
            assert!(!bytes.windows(secret.len()).any(|w| w == secret.as_bytes()));
        }
    }
}

#[test]
fn epic_operations_roll_back_members_and_audit_and_reject_stale_revisions() {
    let e = setup();
    let cli = |args: &[&str]| e.trk(&e.root, args);
    let original = cli(&["epic", "create", "crossing", "-d", "Original"]);
    cli(&["epic", "create", "taken"]);
    cli(&["edit", "00001", "--epic", "crossing"]);
    cli(&["edit", "00002", "--epic", "crossing"]);
    cli(&["claim", "00002"]);
    cli(&["close", "00002"]);
    let store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let entry = |name: &str| {
        local(&e, "navigation")["epics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|epic| epic["name"] == name)
            .unwrap()
            .clone()
    };
    let events = || {
        store
            .read(None, |c| {
                let mut stmt = c.conn.prepare(
                    "SELECT actor, op, payload FROM event WHERE issue_id IS NULL
                     AND (op LIKE 'epic_%' OR op = 'set') ORDER BY seq",
                )?;
                Ok(stmt
                    .query_map([], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .unwrap()
    };
    let before = entry("crossing");
    let operations_before = events();
    let edit = |epic: &Value, name: &str, description: &str| {
        json!({"edit_epic":{
            "name":epic["name"],"revision":epic["revision"],"new_name":name,"description":description
        }})
    };
    let archive =
        |epic: &Value| json!({"archive_epic":{"name":epic["name"],"revision":epic["revision"]}});
    let post = |id: &str, op: &Value, status| operation(&e, &owner, id, op, status);
    let noop = edit(&before, "crossing", "Original");
    assert_eq!(post(&key(), &noop, 200), json!({"name":"crossing"}));
    for name in ["taken", "Bad name"] {
        assert_eq!(
            post(&key(), &edit(&before, name, "Must not persist"), 422)["error"]["code"],
            "invalid_field"
        );
    }

    // Fail the second audit insert after the row update, membership cascade
    // and rename audit insert have all run, inside this disposable database.
    store
        .conn()
        .execute_batch(
            "CREATE TRIGGER fail_description_audit BEFORE INSERT ON event
         WHEN NEW.issue_id IS NULL AND NEW.op = 'set'
           AND json_extract(NEW.payload, '$.epic') = 'passage'
         BEGIN SELECT raise(ABORT, 'fixture audit failure'); END;",
        )
        .unwrap();
    let combined = edit(&before, "passage", "New description");
    let id = key();
    post(&id, &combined, 500);
    assert_eq!(entry("crossing"), before);
    assert_eq!(events(), operations_before);
    for id in ["00001", "00002"] {
        assert_eq!(cli(&["show", id])["epic"], "crossing");
    }
    store
        .conn()
        .execute_batch("DROP TRIGGER fail_description_audit")
        .unwrap();

    assert_eq!(post(&id, &combined, 200), json!({"name":"passage"}));
    assert_eq!(post(&id, &combined, 200), json!({"name":"passage"}));
    assert_eq!(
        post(&key(), &archive(&before), 409)["error"]["code"],
        "stale_epic"
    );
    let active = entry("passage");
    assert_eq!(active["description"], "New description");
    assert_eq!(active["created_by"], original["created_by"]);
    assert_eq!(active["created_at"], original["created_at"]);
    assert_eq!(active["issue_count"], 2);
    assert!(active["archived_at"].is_null());
    for (id, state) in [("00001", "open"), ("00002", "closed")] {
        let issue = cli(&["show", id]);
        assert_eq!(issue["state"], state);
        assert_eq!(issue["epic"], "passage");
    }
    let all = events();
    let changes: Vec<_> = all[operations_before.len()..]
        .iter()
        .map(|(actor, op, payload)| {
            (
                actor.as_str(),
                op.as_str(),
                serde_json::from_str::<Value>(payload).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        changes,
        [
            (
                OWNER,
                "epic_rename",
                json!({"from":"crossing","to":"passage"})
            ),
            (
                OWNER,
                "set",
                json!({"epic":"passage","changes":{"description":{"from":"Original","to":"New description"}}})
            ),
        ]
    );

    cli(&["epic", "edit", "passage", "-d", "Changed"]);
    cli(&["epic", "edit", "passage", "-d", "New description"]);
    let after_aba = events();
    for op in [edit(&active, "future", "Stale"), archive(&active)] {
        assert_eq!(post(&key(), &op, 409)["error"]["code"], "stale_epic");
    }
    assert_eq!(events(), after_aba);
    let active = entry("passage");
    assert_eq!(
        post(&key(), &archive(&active), 200),
        json!({"name":"passage"})
    );
    let archived = entry("passage");
    assert!(!archived["archived_at"].is_null());
    assert_eq!(archived["issue_count"], 2);
    assert_eq!(cli(&["epic", "list"]).as_array().unwrap().len(), 1);
    assert_eq!(
        post(&key(), &edit(&active, "future", "Stale"), 409)["error"]["code"],
        "stale_epic"
    );
    assert_eq!(
        post(&key(), &edit(&archived, "past", ""), 200),
        json!({"name":"past"})
    );
    let previous = entry("past");
    assert_eq!(previous["archived_at"], archived["archived_at"]);
    assert_eq!(previous["created_by"], original["created_by"]);
    assert_eq!(previous["issue_count"], 2);
    assert_eq!(previous["description"], "");
    e.fail(&["edit", "00001", "--epic", "past"], "invalid_field");
    for id in ["00001", "00002"] {
        assert_eq!(cli(&["show", id])["epic"], "past");
    }
    let all = events();
    assert_eq!(
        all[after_aba.len()],
        (
            OWNER.into(),
            "epic_archive".into(),
            r#"{"name":"passage"}"#.into()
        )
    );
}

#[test]
fn writes_require_home_credential_exact_origin_and_strict_input() {
    let e = setup();
    let (_server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let other = Fixture::new();
    let (_second, _) = serve(&other);
    let note = json!({"note":{"issue":"00001","body":"Only once"}});
    let id = key();
    operation(&other, &owner, &id, &note, 401);
    operation(&e, "forged", &id, &note, 401);
    response(
        curl(&e, SOCKET, "operations").args(json_body(&note.to_string())),
        401,
    );
    operation(&e, &owner, "bad", &note, 400);
    for field in ["actor", "role", "generation", "run_id", "force"] {
        let mut forged = note.clone();
        forged["note"][field] = json!("human:forged");
        operation(&e, &owner, &id, &forged, 422);
    }
    let body = note.to_string();
    let header = format!("Idempotency-Key: {id}");
    let from = format!("Origin: {origin}");
    for headers in [
        vec![],
        vec!["Origin: null"],
        vec!["Origin: https://evil.test"],
        vec![&from, "Sec-Fetch-Site: cross-site"],
        vec![&from, "Host: evil.test"],
    ] {
        let mut cmd = curl(&e, &origin, "operations");
        for value in headers {
            cmd.args(["-H", value]);
        }
        request(
            cmd.args(["-H", &header]).args(json_body(&body)),
            &owner,
            403,
        );
    }
    request(
        curl(&e, SOCKET, "operations")
            .args(["-H", &header, "-H", &from])
            .args(json_body(&body)),
        &owner,
        403,
    );
    request(
        curl(&e, SOCKET, "operations")
            .args(["-H", &header, "-H", &header])
            .args(json_body(&body)),
        &owner,
        400,
    );
    assert_eq!(
        local(&e, "issues/00001")["notes"]
            .as_array()
            .unwrap()
            .as_slice(),
        [] as [serde_json::Value; 0]
    );
    request(
        curl(&e, &origin, "operations")
            .args(["-H", &header, "-H", &from])
            .args(json_body(&body)),
        &owner,
        200,
    );
    let mut stream = Stream::subscribe(&e, &origin, &format!("Authorization: Bearer {owner}"), "");
    stream.event("resync");
    request(
        curl(&e, &origin, "session/activity").args(["-X", "POST"]),
        &owner,
        403,
    );
    request(
        curl(&e, &origin, "session/activity").args(["-H", &from, "--data", "unexpected"]),
        &owner,
        400,
    );
    request(
        curl(&e, &origin, "session/activity").args(["-X", "POST", "-H", &from]),
        &owner,
        204,
    );
    request(
        curl(&e, &origin, "session").args(["-X", "DELETE", "-H", &from]),
        &owner,
        204,
    );
    assert_eq!(stream.0.read_line(&mut String::new()).unwrap(), 0);
    request(
        curl(&e, &origin, "session/activity").args(["-X", "POST", "-H", &from]),
        &owner,
        401,
    );
    operation(&e, &owner, &id, &note, 401);
}

#[test]
fn lost_result_survives_restart_and_direct_cli_writes() {
    let e = setup();
    let (_store, run) = managed(&e);
    let (server, origin) = serve(&e);
    let owner = human(&e, &origin);
    let note = json!({"note":{"issue":"00002","body":"Committed"}});
    let id = key();
    let grant = key();
    let delegate = json!({"delegate":{"run_id":run,"generation":1}});
    // Drop both connections after the commit but before consuming either result.
    for (key, op) in [(&id, &note), (&grant, &delegate)] {
        let mut connection = TcpStream::connect(origin.strip_prefix("http://").unwrap()).unwrap();
        connection
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let body = op.to_string();
        write!(connection, "POST /api/v1/operations HTTP/1.0\r\nHost: {}\r\nOrigin: {origin}\r\nAuthorization: Bearer {owner}\r\nIdempotency-Key: {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", &origin[7..], body.len()).unwrap();
        let mut status = [0; 12];
        connection.read_exact(&mut status).unwrap();
        assert_eq!(&status, b"HTTP/1.0 200");
    }
    drop(server);
    let history = e.trk(&e.root, &["log", "00002"]);
    let committed = history.as_array().unwrap().last().unwrap();
    assert_eq!(committed["actor"], OWNER);
    e.trk(&e.root, &["note", "00002", "Offline CLI"]);
    let (_server, restarted) = serve(&e);
    operation(&e, &owner, &id, &note, 401);
    let paired = human(&e, &restarted);
    let saved = operation(&e, &paired, &id, &note, 200);
    assert_eq!(saved["seq"], committed["seq"]);
    assert_eq!(operation(&e, &paired, &id, &note, 200), saved);
    operation(
        &e,
        &paired,
        &id,
        &json!({"note":{"issue":"00001","body":"Committed"}}),
        409,
    );
    assert_eq!(
        operation(&e, &paired, &grant, &delegate, 409)["error"]["code"],
        "outcome_unknown"
    );
    let detail = local(&e, "issues/00002");
    assert_eq!(detail["notes"].as_array().unwrap().len(), 2);
    assert_eq!(detail["notes"][1]["body"], "Offline CLI");
    let invalid = key();
    assert_eq!(
        operation(
            &e,
            &paired,
            &invalid,
            &json!({"note":{"issue":"99999","body":"Missing"}}),
            404
        )["error"]["code"],
        "not_found"
    );
    operation(&e, &paired, &invalid, &note, 200);
}
