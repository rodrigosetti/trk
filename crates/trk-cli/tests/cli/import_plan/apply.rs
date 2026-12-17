use super::*;

#[path = "archive.rs"]
mod archive;

fn manifest(e: &Env, name: &str) -> String {
    e.dir
        .path()
        .join(name)
        .join("plan.json")
        .to_str()
        .unwrap()
        .to_owned()
}

/// Include sidecars, session artifacts and configuration, not just logical rows.
fn unchanged(e: &Env, projects: &[&Path], action: impl FnOnce()) {
    let capture = || {
        std::iter::once(snapshot(&e.trk_dir()))
            .chain(projects.iter().map(|path| snapshot(path)))
            .collect::<Vec<_>>()
    };
    let before = capture();
    action();
    for (i, (old, new)) in before.iter().zip(capture()).enumerate() {
        assert!(old.keys().eq(new.keys()), "files changed in input {i}");
        for (path, value) in old {
            assert!(new[path] == *value, "input {i} changed: {}", path.display());
        }
    }
}

fn build(e: &Env, projects: &[&Path], name: &str) -> Value {
    let p = plan(e, projects, name);
    assert_eq!(p["status"], "review", "{}", p["blockers"]);
    let file = manifest(e, name);
    for command in ["apply", "verify"] {
        unchanged(e, projects, || {
            e.ok(&["import", command, &file]);
        });
    }
    p
}

fn keys<'a>(p: &'a Value, path: &Path) -> &'a Value {
    &p["mappings"][source(p, path)["token"].as_str().unwrap()]
}

fn number(value: &Value) -> i64 {
    value.as_str().unwrap().parse().unwrap()
}

fn git(path: &Path, args: &[&str]) -> Vec<u8> {
    let out = StdCommand::new("git")
        .current_dir(path)
        .args([
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "user.name=Test",
            "-c",
            "user.email=t@e.st",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    out.stdout
}

fn standard() -> (Env, String) {
    let e = Env::with_install(true);
    let config = trk_core::seed::BUNDLE_CONFIG
        .replace("{{COMPOSITION}}", "local")
        .replace("{{EMAIL_LINE}}", "email = 'alice@example.com'");
    fs::write(e.trk_dir().join("config.toml"), &config).unwrap();
    (e, config)
}

#[test]
fn fresh_activation_preserves_manual_wait_graph_and_repository_launch_policy() {
    let (e, config) = standard();
    let api = project(e.dir.path(), "api", true);
    let dir = api.join(".trk");
    let marker = e.dir.path().join("verification-ran");
    let mut legacy = config.replace(
        "verify = \"\"",
        &format!(
            "base = 'api-base'\nverify = \"touch '{}'\"",
            marker.display()
        ),
    );
    legacy.push_str(
        "\n[tags]\nservice = 'Preserve service behavior.'\n[issues]\nprefix = 'app'\n[prompts.local]\nsource = 'file'\npath = 'local.j2'\n",
    );
    fs::write(dir.join("config.toml"), legacy).unwrap();
    fs::write(dir.join("local.j2"), "Keep app-4kq literal").unwrap();
    git(&api, &["add", "-f", ".trk/config.toml", ".trk/local.j2"]);
    git(
        &api,
        &["commit", "--no-gpg-sign", "-qm", "Project settings"],
    );
    let head = git(&api, &["rev-parse", "HEAD"]);
    git(&api, &["branch", "api-base"]);
    let content = json!({
        "kind":"fields", "fields":["scope", "acceptance_criteria"],
        "answers":{"scope":"Keep app-4kq\nexactly.", "acceptance_criteria":"No rewrite"},
        "origin":{"catalog":"original app-4kq"}
    });
    let db = Connection::open(dir.join("trk.db")).unwrap();
    db.execute(
        "UPDATE issue SET state='open',closed_at=NULL,close_reason=NULL,blocker_mode='any',
            content=?1,difficulty='hard',tags='[\"service\"]' WHERE id='web-4kq'",
        [content.to_string()],
    )
    .unwrap();
    db.execute_batch(r#"
        BEGIN;
        PRAGMA defer_foreign_keys=ON;
        INSERT INTO harness VALUES ('omp');
        INSERT INTO actor(id,kind,harness,on_behalf_of,first_seen)
          VALUES ('agent:omp:prior','agent','omp','human:test','2026-01-01');
        INSERT INTO run(id,issue_id,actor,harness,branch,authority_generation,current_claim,phase,created_at,ended_at,outcome)
          VALUES ('prior','web-4kq','agent:omp:prior','omp','main',1,8,'ended','2026-01-01','2026-01-01','released');
        INSERT INTO claim(id,issue_id,actor,claimed_at,released_at,release_reason,run_id,authority_generation)
          VALUES (8,'web-4kq','agent:omp:prior','2026-01-01','2026-01-01','unclaimed','prior',1);
        INSERT INTO issue(id,title,state,type,created_by,created_at,updated_at,waiting_reason) VALUES
          ('app-hmn','Decision','waiting','change','human:test','2026-01-01','2026-01-01','review app-4kq'),
          ('app-all','All required','open','change','human:test','2026-01-01','2026-01-01',NULL);
        INSERT INTO event VALUES(12,'app-hmn','human:test','2026-01-01','wait','{"wait_id":"manual"}');
        INSERT INTO accepted_wait VALUES('manual','app-hmn',12,NULL,
          '{"kind":"manual","wait_id":"manual","revision":12,"accepted_at":"2026-01-01T00:00:00Z","pending_work":"review app-4kq","obligations":{}}');
        INSERT INTO dep VALUES('app-hmn','web-4kq','human:test','2026-01-01'),
          ('app-hmn','app-all','human:test','2026-01-01'),('app-4kq','app-all','human:test','2026-01-01');
        COMMIT;
    "#).unwrap();
    drop(db);

    let p = build(&e, &[&api], "review");
    let file = manifest(&e, "review");
    unchanged(&e, &[&api], || {
        e.err(
            &["import", "activate", &file, "--as", "agent:omp:fixture"],
            5,
            "not_permitted",
        );
    });
    e.ok(&["import", "activate", &file]);
    assert!(!dir.join("trk.db").exists());
    assert_eq!(git(&api, &["rev-parse", "HEAD"]), head);
    let converted: toml::Table =
        toml::from_str(&fs::read_to_string(dir.join("config.toml")).unwrap()).unwrap();
    assert!(
        converted
            .get("issues")
            .and_then(|t| t.get("prefix"))
            .is_none()
    );
    assert!(converted["run"].get("worktrees").is_none());
    assert_eq!(
        converted["prompts"]["local"]["path"].as_str(),
        Some("local.j2")
    );
    assert_eq!(
        fs::read_to_string(dir.join("local.j2")).unwrap(),
        "Keep app-4kq literal"
    );
    assert_eq!(
        fs::read_to_string(e.trk_dir().join("config.toml")).unwrap(),
        config
    );

    let ids = &keys(&p, &api)["issue"];
    let waiting = e.ok(&[
        "show",
        ids["app-hmn"].as_str().unwrap(),
        "--with",
        "runs,claims",
    ]);
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["waiting"]["kind"], "manual");
    assert_eq!(waiting["waiting"]["pending_work"], "review app-4kq");
    assert!(waiting["claim"].is_null() && waiting["waiting"].get("schedule").is_none());
    assert_eq!(waiting["claims"], json!([]));
    assert_eq!(waiting["runs"], json!([]));
    let schedule = e.ok(&["queue", "schedule"]);
    for field in ["queued", "scheduled", "stalled"] {
        assert_eq!(schedule[field], json!([]));
    }
    assert_eq!(e.ok(&["queue", "status"])["enabled"], false);
    let all = e.ok(&["show", ids["app-all"].as_str().unwrap()]);
    assert_eq!(all["derived"]["blocked_by"], json!([ids["app-hmn"]]));
    let ready = e.ok(&["ready", "--repo", api.to_str().unwrap()]);
    assert_eq!(ready.as_array().unwrap().len(), 1);
    assert_eq!(ready[0]["id"], ids["web-4kq"]);
    assert_eq!(ready[0]["blocker_mode"], "any");
    assert_eq!(
        ready[0]["derived"]["progress"],
        json!({"total":2,"closed":1})
    );
    assert_eq!(ready[0]["content"], content);
    assert_eq!(ready[0]["difficulty"], "hard");
    assert_eq!(ready[0]["tags"], json!(["service"]));
    // A prior historical branch named 'main' must not be selected for a
    // fresh launch: that branch already belongs to the primary checkout.
    let preview = e.ok(&[
        "run",
        ids["web-4kq"].as_str().unwrap(),
        "--dry-run",
        "--full",
    ]);
    assert_eq!(preview["base"], "api-base");
    assert_eq!(preview["landing_kind"], "local_merge");
    assert_eq!(preview["issue"]["repository"]["primary_root"], json!(api));
    assert!(!marker.exists());
}

#[test]
fn mapped_issue_lands_and_collects_only_in_its_imported_checkout() {
    let (e, config) = standard();
    let api = project(e.dir.path(), "api", true);
    let web = project(e.dir.path(), "web", true);
    let legacy = config.replace(
        "verify = \"\"",
        r#"base = "main"
verify = 'test -f delivered && git rev-parse HEAD > "$HOME/verified"'"#,
    ) + r#"
[issues]
prefix = "app"
[compute]
default = "compute.local"
[compute.profiles.local]
harness = "harnesses.local"
[harnesses.local]
command = "/bin/sh"
args = ["-ec", '''
test "$(git branch --show-current)" = "trk/$TRK_ISSUE"
printf '%s' "$TRK_ISSUE" > delivered
git add delivered
git -c user.name=Test -c user.email=t@e.st commit -qm change
trk --json wait "$TRK_ISSUE" --gate local-merged --reason Land >&2
''']
tool_policy = { unrestricted = [] }
briefing = "arg"
"#;
    for repo in [&api, &web] {
        fs::write(repo.join(".git/info/exclude"), "/.trk/\n").unwrap();
        fs::write(repo.join(".trk/config.toml"), &legacy).unwrap();
        git(repo, &["commit", "-q", "--allow-empty", "-m", "base"]);
    }
    let p = build(&e, &[&api, &web], "review");
    let verified = e.dir.path().join("home/verified");
    e.ok(&["import", "activate", &manifest(&e, "review")]);
    let id = keys(&p, &api)["issue"]["app-4kq"].as_str().unwrap();
    let other = keys(&p, &web)["issue"]["app-4kq"].as_str().unwrap();
    let history = e.ok(&["show", other, "--with", "all"]);
    e.ok(&["reopen", id, "-m", "Deliver a correction"]);
    e.ok(&[
        "edit",
        id,
        "--field",
        "scope=Record the mapped ID",
        "--field",
        "acceptance_criteria=The delivered file identifies this issue",
    ]);
    let run = e.ok(&["run", id, "--foreground"]);
    assert_eq!(run["exit_code"], 0, "{run}");
    let tree = Path::new(run["worktree"].as_str().unwrap());
    let accepted = git(tree, &["rev-parse", "HEAD"]);
    assert!(!api.join("delivered").exists() && !verified.exists());
    let pass = e.ok(&["queue", "run", id]);
    assert_eq!(pass["results"][0]["result"], "passed", "{pass}");
    assert_eq!(fs::read(verified).unwrap(), accepted);
    assert_eq!(git(&api, &["rev-parse", "HEAD"]), accepted);
    assert_eq!(fs::read_to_string(api.join("delivered")).unwrap(), id);
    let shown = e.ok(&["show", id, "--with", "all"]);
    assert_eq!(shown["close_reason"], "done");
    let receipt = &shown["gate_result"]["evidence"]["observation"]["receipt"];
    assert_eq!(
        receipt["bindings"]["repository_id"],
        source(&p, &api)["repository_id"]
    );
    let oid = std::str::from_utf8(&accepted).unwrap().trim();
    for key in ["published_oid", "verified_oid"] {
        assert_eq!(receipt["evidence"][key]["value"], oid);
    }
    e.ok(&["gc", id]);
    assert!(!tree.exists());
    assert!(!web.join("delivered").exists());
    assert_eq!(e.ok(&["show", other, "--with", "all"]), history);
    let retained = e.ok(&["show", id, "--with", "all"]);
    assert_eq!(retained["notes"][1]["amends"], retained["notes"][0]["seq"]);
    assert_eq!(retained["gate_result"], shown["gate_result"]);
}

// Deliberately repeat *all* identifiers between projects, including the immutable
// receipt bindings. Different evidence makes cross-wiring observable in `show`.
fn history(path: &Path, artifact: &str) -> (String, String) {
    let db = Connection::open(path.join(".trk/trk.db")).unwrap();
    db.execute_batch(r#"
        INSERT INTO harness VALUES ('omp');
        INSERT INTO actor(id,kind,harness,on_behalf_of,first_seen)
          VALUES ('agent:omp:session','agent','omp','human:test','2026-01-01');
        INSERT INTO run(id,issue_id,actor,harness,branch,authority_generation,current_claim,phase,created_at,ended_at,outcome)
          VALUES ('run-1','app-4kq','agent:omp:session','omp','app-4kq',1,7,'ended','2026-01-01','2026-01-01','done');
        UPDATE claim SET actor='agent:omp:session',run_id='run-1',authority_generation=1 WHERE id=7;
        INSERT INTO run_session VALUES('run-1',991,'old birth','old host',1);
        INSERT INTO link VALUES('app-4kq','https://example.test/app-4kq','Evidence','human:test','2026-01-01');
        INSERT INTO event VALUES
          (2,'app-4kq','agent:omp:session','2026-01-01','claim','{"claim":7,"run_id":"run-1"}'),
          (12,'web-4kq','human:test','2026-01-01','create','{"followup_of":"app-4kq"}'),
          (13,'web-4kq','human:test','2026-01-01','wait','{"wait_id":"wait-1"}'),
          (14,'web-4kq','human:test','2026-01-01','note','{"body":"Reserved attempt","gate_attempt":{"wait_id":"wait-1","attempt_id":"attempt-1"}}'),
          (15,'web-4kq','human:test','2026-01-01','check','{"wait_id":"wait-1","result_id":"result-1"}');
    "#).unwrap();
    let at = "2026-01-01T00:00:00Z";
    let bindings =
        json!({"issue_id":"web-4kq","revision":13,"wait_id":"wait-1","attempt_id":"attempt-1"});
    let wait = json!({
        "kind":"gated", "wait_id":"wait-1", "revision":13, "accepted_at":at,
        "pending_work":"Publish web-4kq", "gate":"release", "definition_fingerprint":"sha256:pinned",
        "inputs":{}, "context":{"issue_id":"web-4kq"}, "display":{"fields":[],"link_hosts":[]},
        "handler":{"kind":"executable","protocol":"gate-v1","argv":["/usr/bin/touch",path.join("replayed")]},
        "schedule":{"interval_seconds":60,"timeout_ms":1000,"next_check_at":at},
        "on_pass":"close", "purpose":"completion", "obligations":{"receipt":{
            "bindings":["issue_id","revision","wait_id","attempt_id"],
            "evidence":{"artifact":"string"},"attestations":["publish"]
        }}
    });
    let result = json!({
        "wait_id":"wait-1", "result_id":"result-1", "attempt_id":"attempt-1",
        "accepted":wait, "started_at":at, "finished_at":at, "last_checked_at":at,
        "evidence":{"kind":"observation","observation":{
            "protocol":"gate-v1", "outcome":"satisfied", "summary":"Published", "facts":{},
            "receipt":{"bindings":bindings,"evidence":{"artifact":{"type":"string","value":artifact}},
                "attestations":["proof-1"]}
        }},
        "attestations":{"publish":{"reference":"proof-1","bindings":bindings,"evidence":{"artifact":artifact}}}
    });
    // Preserve the stored bytes even when normal JSON serialization would differ.
    let wait = serde_json::to_string_pretty(&wait).unwrap();
    let result = serde_json::to_string_pretty(&result).unwrap();
    db.execute(
        "INSERT INTO accepted_wait VALUES('wait-1','web-4kq',13,NULL,?1)",
        [&wait],
    )
    .unwrap();
    db.execute(
        "INSERT INTO gate_result VALUES('result-1','wait-1','attempt-1',?1,?2)",
        [at, &result],
    )
    .unwrap();
    (wait, result)
}

#[test]
fn batch_then_later_addition_keeps_local_history_and_source_scoped_navigation() {
    let e = Env::new();
    e.ok(&["epic", "create", "shared", "-d", "Installation epic"]);
    let local = e.create(&["Existing", "--id", "00001", "--epic", "shared"]);
    e.ok(&["claim", &local]);
    e.ok(&["release", &local, "-m", "Destination history"]);
    let show = |id: &str| e.ok(&["show", id, "--with", "all", "--mentions"]);
    let original = show(&local);
    let api = project(e.dir.path(), "api", true);
    let notes = project(e.dir.path(), "notes", false);
    let a = history(&api, "api-release");
    let b = history(&notes, "notes-release");
    let prose = "先 ../notes:app-4kq; see .:web-4kq. Ciphertext remains app-4kq.";
    let db = Connection::open(api.join(".trk/trk.db")).unwrap();
    db.execute("INSERT INTO event VALUES(16,'app-4kq','human:test','2026-01-01','note',json_object('body',?1))", [prose]).unwrap();
    db.execute_batch(
        "UPDATE epic SET archived_at='2026-01-03';
        UPDATE issue SET description='Legacy heliotrope app-4kq' WHERE id='app-4kq';
        DELETE FROM search;",
    )
    .unwrap();
    drop(db);
    let p = build(&e, &[&api, &notes], "batch");
    let file = manifest(&e, "batch");
    e.ok(&["import", "activate", &file]);
    assert!(!api.join(".trk/trk.db").exists() && !notes.join(".trk/trk.db").exists());
    assert_eq!(e.ok(&["sessions"]), json!([]));
    assert_eq!(e.ok(&["list", "due"]), json!([]));
    let first = e.ok(&["log"]);
    unchanged(&e, &[&api, &notes], || {
        e.ok(&["import", "apply", &file]);
    });
    assert_eq!(e.ok(&["log"]), first);
    assert_eq!(show(&local), original);
    let ambiguous = e.err(&["import", "lookup", "app-4kq"], 2, "ambiguous_reference");
    let candidates = ambiguous["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    e.err(&["show", "app-4kq"], 3, "not_found");
    let ka = keys(&p, &api);
    let kb = keys(&p, &notes);
    assert_ne!(ka["epic"]["shared"], kb["epic"]["shared"]);
    assert_ne!(ka["run"]["run-1"], kb["run"]["run-1"]);
    assert_ne!(ka["claim"]["7"], kb["claim"]["7"]);
    let epics = e.ok(&["epic", "list", "--all"]);
    for (path, k, (wait, result)) in [(&api, ka, a), (&notes, kb, b)] {
        let token = source(&p, path)["token"].as_str().unwrap();
        let lookup = e.ok(&["import", "lookup", "app-4kq", "--source", token]);
        assert!(candidates.contains(&lookup));
        assert_eq!(lookup["id"], k["issue"]["app-4kq"]);
        let application = show(lookup["id"].as_str().unwrap());
        let web = show(k["issue"]["web-4kq"].as_str().unwrap());
        assert_eq!(
            application["title"],
            path.file_name().unwrap().to_str().unwrap()
        );
        assert_eq!(application["epic"], k["epic"]["shared"]);
        assert_ne!(application["epic"], "shared");
        let epic = epics
            .as_array()
            .unwrap()
            .iter()
            .find(|epic| epic["name"] == application["epic"])
            .unwrap();
        assert_eq!(epic["issue_count"], 2);
        assert_eq!(epic["archived_at"].is_string(), path == &api);
        assert_eq!(web["deps"]["blocked_by"][0]["id"], application["id"]);
        assert_eq!(
            web["events"][0]["payload"]["followup_of"],
            application["id"]
        );
        assert_eq!(
            application["links"][0]["url"],
            "https://example.test/app-4kq"
        );
        assert_eq!(application["notes"][0]["body"], "historical text");
        assert_eq!(application["notes"][0]["seq"], number(&k["event"]["9"]));
        assert_eq!(
            application["notes"][1]["amends"],
            application["notes"][0]["seq"]
        );
        assert_eq!(application["notes"][1]["seq"], number(&k["event"]["11"]));
        assert_eq!(application["claims"][0]["release_reason"], "closed");
        assert_eq!(application["claims"][0]["on_behalf_of"], "human:test");
        assert_eq!(application["claims"][0]["run_id"], k["run"]["run-1"]);
        assert_eq!(application["runs"][0]["id"], k["run"]["run-1"]);
        assert_eq!(application["runs"][0]["branch"], "app-4kq");
        assert_eq!(application["runs"][0]["phase"], "ended");
        assert_eq!(application["events"][1]["actor"], "agent:omp:session");
        assert_eq!(
            application["events"][1]["payload"]["claim"],
            number(&k["claim"]["7"])
        );
        assert_eq!(
            application["events"][1]["payload"]["run_id"],
            application["runs"][0]["id"]
        );
        let evidence: Value = serde_json::from_str(&result).unwrap();
        assert_eq!(web["gate_result"]["evidence"], evidence["evidence"]);
        assert_eq!(web["gate_result"]["attestations"], evidence["attestations"]);
        let store = trk_core::Store::open_read_only(
            &e.trk_dir().join("trk.db"),
            trk_core::StoreOpts::default(),
        )
        .unwrap();
        for (kind, key, bytes) in [
            ("event", "11", r#"{"body":"correction","amends":9}"#),
            ("accepted_wait", "wait-1", wait.as_str()),
            ("gate_result", "result-1", result.as_str()),
        ] {
            let record = store
                .read(None, |ctx| ctx.import_mapping(token, kind, key))
                .unwrap()
                .unwrap();
            assert_eq!(record.original.as_deref(), Some(bytes.as_bytes()));
        }
    }
    let api_id = ka["issue"]["app-4kq"].as_str().unwrap();
    let application = show(api_id);
    assert_eq!(application["repository"]["primary_root"], json!(api));
    assert!(show(kb["issue"]["app-4kq"].as_str().unwrap())["repository"].is_null());
    assert_eq!(application["description"], "Legacy heliotrope app-4kq");
    assert_eq!(application["notes"][2]["body"], prose);
    let references = &application["mentions"]["notes"][0];
    assert_eq!(references["seq"], application["notes"][2]["seq"]);
    let spans = &references["mentions"];
    assert_eq!(spans[0]["id"], kb["issue"]["app-4kq"]);
    assert_eq!(spans[1]["id"], ka["issue"]["web-4kq"]);
    for query in ["text~heliotrope", "text~ciphertext"] {
        let hits = e.ok(&["list", query]);
        assert_eq!(hits.as_array().unwrap().len(), 1);
        assert_eq!(hits[0]["id"], api_id);
    }

    let extra = project(e.dir.path(), "extra", false);
    Connection::open(extra.join(".trk/trk.db"))
        .unwrap()
        .execute_batch(
            r#"
        INSERT INTO event VALUES
          (12,'web-4kq','human:test','2026-01-01','create','{"followup_of":"../api:app-4kq"}'),
          (13,'web-4kq','human:test','2026-01-01','note','{"body":"See ../api:app-4kq"}');
    "#,
        )
        .unwrap();
    let later = build(&e, &[&extra], "later");
    e.ok(&["import", "activate", &manifest(&e, "later")]);
    let follow = show(keys(&later, &extra)["issue"]["web-4kq"].as_str().unwrap());
    assert_eq!(follow["events"][0]["payload"]["followup_of"], api_id);
    assert_eq!(follow["mentions"]["notes"][0]["mentions"][0]["id"], api_id);
    assert_eq!(show(api_id), application);
    assert!(!api.join("replayed").exists() && !notes.join("replayed").exists());
    assert_eq!(show(&local), original);
}

#[test]
fn inspection_only_never_builds_even_the_valid_part_of_a_batch() {
    let (e, config) = standard();
    let good = project(e.dir.path(), "good", false);
    let marker = e.dir.path().join("legacy-check-ran");
    for problem in [
        "unsupported",
        "claim",
        "execution",
        "publication",
        "policy",
        "unknown",
    ] {
        let bad = project(e.dir.path(), problem, true);
        let dir = bad.join(".trk");
        fs::write(dir.join("config.toml"), &config).unwrap();
        let db = Connection::open(dir.join("trk.db")).unwrap();
        match problem {
            "unsupported" => db.pragma_update(None, "user_version", 99).unwrap(),
            "claim" => db.execute_batch("
                UPDATE issue SET state='claimed',closed_at=NULL,close_reason=NULL WHERE id='app-4kq';
                INSERT INTO claim(issue_id,actor,claimed_at) VALUES('app-4kq','human:test','2026-01-02');
            ").unwrap(),
            "execution" => {
                db.execute(
                    "UPDATE issue SET state='waiting',closed_at=NULL,close_reason=NULL,waiting_check=?1
                     WHERE id='app-4kq'",
                    [format!("touch '{}'", marker.display())],
                ).unwrap();
            }
            "publication" => {
                let op = dir.join("checks/operations/wait-1");
                fs::create_dir_all(&op).unwrap();
                fs::write(op.join("operation.json"), r#"{"stage":"publishing","operation_id":"pending"}"#).unwrap();
            }
            // A valid manifest, but dropping its installation-only policy would
            // silently enable chat resume for a project that had disabled it.
            "policy" => fs::write(dir.join("config.toml"), config.replace("chat_resume = true", "chat_resume = false")).unwrap(),
            "unknown" => db.execute_batch(r#"
                INSERT INTO event VALUES(12,'app-4kq','human:test','2026-01-01','set',
                    '{"future_authority":{"claim":7,"run":"session"}}');
            "#).unwrap(),
            _ => unreachable!(),
        }
        drop(db);
        let name = format!("review-{problem}");
        unchanged(&e, &[&good, &bad], || {
            let p = plan(&e, &[&good, &bad], &name);
            assert_eq!(p["status"], "inspection_only", "{problem}");
            e.err(
                &["import", "apply", &manifest(&e, &name)],
                4,
                "invalid_state",
            );
        });
        assert!(
            !e.dir
                .path()
                .join(name)
                .join("build/candidate.sqlite")
                .exists()
        );
        assert!(!marker.exists());
    }
}

#[test]
fn changed_snapshot_or_rewritten_review_cannot_replace_reviewed_inputs() {
    let e = Env::new();
    let api = project(e.dir.path(), "api", false);
    let mut p = plan(&e, &[&api], "review");
    let file = manifest(&e, "review");
    let token = source(&p, &api)["token"].as_str().unwrap().to_owned();
    // Tamper with both files consistently: equality of the two exports alone
    // must not authorize different mappings.
    let ids = &mut p["mappings"][&token]["issue"];
    let original = ids["app-4kq"].take();
    ids["app-4kq"] = ids["web-4kq"].take();
    ids["web-4kq"] = original;
    fs::write(&file, serde_json::to_vec_pretty(&p).unwrap()).unwrap();
    fs::write(
        e.dir.path().join("review/mappings.json"),
        serde_json::to_vec_pretty(&p["mappings"]).unwrap(),
    )
    .unwrap();
    unchanged(&e, &[&api], || {
        e.err(&["import", "apply", &file], 4, "invalid_state");
    });

    plan(&e, &[&api], "stale");
    Connection::open(api.join(".trk/trk.db"))
        .unwrap()
        .execute_batch("UPDATE issue SET title='Changed after review' WHERE id='app-4kq'")
        .unwrap();
    unchanged(&e, &[&api], || {
        e.err(
            &["import", "apply", &manifest(&e, "stale")],
            4,
            "invalid_state",
        );
    });
    build(&e, &[&api], "refreshed");
    let local = e.create(&["Arrived after verification"]);
    unchanged(&e, &[&api], || {
        e.err(
            &["import", "activate", &manifest(&e, "refreshed")],
            4,
            "invalid_state",
        );
    });
    assert_eq!(
        e.ok(&["show", &local])["title"],
        "Arrived after verification"
    );
    e.err(&["import", "lookup", "app-4kq"], 3, "not_found");
}

#[test]
fn edits_to_a_verified_candidate_void_cutover_authority() {
    let e = Env::new();
    let api = project(e.dir.path(), "api", false);
    build(&e, &[&api], "review");
    let file = manifest(&e, "review");
    let candidate = e.dir.path().join("review/build/candidate.sqlite");
    let db = Connection::open_with_flags(&candidate, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)
        .unwrap();
    assert_eq!(
        db.execute("UPDATE issue SET title='Changed' WHERE title='api'", [])
            .unwrap(),
        1
    );
    drop(db);
    // A valid SQLite database with the same schema, counts, IDs and graph
    // still isn't the reviewed candidate. Check activation *before* reverifying.
    for command in ["activate", "verify"] {
        unchanged(&e, &[&api], || {
            e.err(&["import", command, &file], 4, "invalid_state");
        });
    }
    assert_eq!(e.ok(&["list"]), json!([]));
}
