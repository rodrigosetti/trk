use super::*;
use sha2::{Digest, Sha256};

const PRE: &str = "wait-00000000-0000-0000-0000-000000000001";
const SUPERSEDED: &str = "wait-00000000-0000-0000-0000-000000000002";
const ABANDONED: &str = "wait-00000000-0000-0000-0000-000000000003";
const LATER: &str = "wait-00000000-0000-0000-0000-000000000004";
const ANOTHER: &str = "wait-00000000-0000-0000-0000-000000000005";
const AT: &str = "2026-01-02T12:00:00Z";

fn hash(bytes: &[u8]) -> String {
    data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
}

fn digest(mut value: Value) -> String {
    value.sort_all_objects();
    format!("sha256:{}", hash(&serde_json::to_vec(&value).unwrap()))
}

fn publication_env() -> Env {
    let mut env = Env::new();
    // Exercise ambient filters even on hosts without Git LFS.
    let home = env.dir.path().join("home");
    fs::create_dir_all(&home).unwrap();
    fs::write(
        home.join(".gitconfig"),
        "[filter \"lfs\"]\nrequired = true\n",
    )
    .unwrap();

    // Review clears GIT_* before spawning Git. Set the config boundary at
    // exec instead, leaving the checkout's own config visible to the probe.
    let bin = env.dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let wrapper = bin.join("git");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null
PATH=${PATH#*:}
exec git "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(wrapper, fs::Permissions::from_mode(0o755)).unwrap();
    env.path = Some(
        std::env::join_paths(
            std::iter::once(bin).chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap(),
    );
    env
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .current_dir(root)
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
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

fn commit(root: &Path, message: &str) -> String {
    git(
        root,
        &["commit", "--allow-empty", "--no-gpg-sign", "-qm", message],
    );
    git(root, &["rev-parse", "HEAD"])
}

fn save(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

struct Fixture {
    env: Env,
    root: PathBuf,
    tracker: PathBuf,
    review: PathBuf,
    manifest: Value,
}

fn publication_status(class: &str, root: &Path) -> (&'static str, String) {
    match class {
        "pre" => (
            "blocked",
            format!("Dirty index or worktree: {}", root.display()),
        ),
        "partial" => (
            "publishing",
            "Primary checkout changed during publication".into(),
        ),
        "abandoned" => (
            "publishing",
            "Git read-tree: error: Entry 'test' not uptodate. Cannot merge.".into(),
        ),
        _ => (
            "published",
            "Accepted issue revision verified and landed".into(),
        ),
    }
}

fn seed_history(env: &Env, root: &Path, tracker: &Path) {
    fs::write(root.join(".gitignore"), "/.trk/\n").unwrap();
    git(root, &["add", ".gitignore"]);
    let base = commit(root, "base");
    git(root, &["checkout", "-qb", "historical"]);
    let old = commit(root, "verified attempt");
    let landed = commit(root, "verified replacement");
    git(root, &["checkout", "-qb", "abandoned", &base]);
    let abandoned = commit(root, "not delivered");
    git(root, &["checkout", "-q", "main"]);
    git(root, &["merge", "--ff-only", &landed]);
    let verify = format!(
        "touch {}/verification-must-not-run",
        env.dir.path().display()
    );
    let bytes = include_bytes!("../../../../../bundles/standard/bin/local-merged");
    let sha = hash(bytes);
    let pin = tracker
        .join("checks/artifacts")
        .join(&sha)
        .join("local-merged");
    fs::create_dir_all(pin.parent().unwrap()).unwrap();
    fs::write(&pin, bytes).unwrap();

    let db = Connection::open(tracker.join("trk.db")).unwrap();
    db.execute_batch(
        "UPDATE issue SET close_reason='abandoned' WHERE id='app-4kq';
            INSERT INTO claim(id,issue_id,actor,claimed_at,released_at,release_reason) VALUES
            (8,'app-4kq','human:test','2026-01-01','2026-01-02','closed'),
            (9,'web-4kq','human:test','2026-01-01','2026-01-02','closed');",
    )
    .unwrap();
    let event = |seq, issue, op, payload: Value| {
        db.execute(
            "INSERT INTO event VALUES(?1,?2,'human:test',?3,?4,?5)",
            rusqlite::params![seq, issue, AT, op, payload.to_string()],
        )
        .unwrap()
    };
    for (wait, issue, revision, claim, accepted, verified, class) in [
        (PRE, "web-4kq", 20, 9, &old, &old, "pre"),
        (SUPERSEDED, "web-4kq", 30, 9, &old, &old, "partial"),
        (
            ABANDONED,
            "app-4kq",
            40,
            8,
            &abandoned,
            &abandoned,
            "abandoned",
        ),
        (LATER, "web-4kq", 60, 9, &old, &landed, "passed"),
        (ANOTHER, "web-4kq", 70, 9, &old, &landed, "passed"),
    ] {
        let op = tracker.join("checks/operations").join(wait);
        fs::create_dir_all(&op).unwrap();
        fs::write(op.join("operation.lock"), []).unwrap();
        let head = if class == "abandoned" {
            "abandoned"
        } else {
            "historical"
        };
        let pin_ref = json!({"path":pin,"sha256":format!("sha256:{sha}")});
        let mut context = json!({"issue":issue,"repository":root.join(".git"),"primary_worktree":root,
                "worktree":root.join(".trk/worktrees").join(head),"base":"main","head":head,"branch":head,
                "head_oid":accepted,"verify":verify,"definition_fingerprint":"sha256:gate","landing":"landings.local_merge",
                "policy":{"delivery":"verified-local"}});
        let accepted_snapshot = json!({"wait_id":wait,"revision":revision,"kind":"gated","gate":"std.gates.local-merged",
                "purpose":"completion","on_pass":"close","inputs":{},"definition_fingerprint":"sha256:gate",
                "accepted_at":AT,"pending_work":"land",
                "display":{"fields":[
                    {"key":"stage","label":"Stage","type":"string"},
                    {"key":"base_oid","label":"Base","type":"string"},
                    {"key":"verified_oid","label":"Verified","type":"string"},
                    {"key":"published_oid","label":"Published","type":"string"}],"link_hosts":[]},
                "schedule":{"interval_seconds":60,"timeout_ms":1000,"next_check_at":AT},
                "original_claim":{"id":claim,"issue_id":issue,"actor":"human:test","claimed_at":AT,"worktree":context["worktree"]},
                "context":context,
                "obligations":{"landing":"landings.local_merge","receipt":{
                    "bindings":["wait_id","revision","repository","base","head"],
                    "evidence":{"accepted_oid":"string","base_oid":"string","operation_id":"string",
                                "published_oid":"string","verification":"string","verified_oid":"string"},
                    "attestations":["branch:land"]}},"handler":{"kind":"executable","protocol":"gate-v1","cwd":pin.parent(),
                    "pin":pin_ref,"argv":[pin],"brokers":{"branch:land":{"pin":pin_ref,"cwd":pin.parent(),"argv":[pin,"--reconcile"],"recoverable":true}}}});
        db.execute(
            "INSERT INTO accepted_wait VALUES (?1,?2,?3,?4,?5)",
            rusqlite::params![wait, issue, revision, claim, accepted_snapshot.to_string()],
        )
        .unwrap();
        let result = format!("result-{revision}");
        let attempt = format!("attempt-{revision}");
        let operation = format!("00000000-0000-0000-0000-{revision:012}");
        let passed = class == "passed";
        let (stage, summary) = publication_status(class, root);

        let bindings = json!({"wait_id":wait,"revision":revision,"base":"main","head":head,"repository":root.join(".git")});
        context["operation_dir"] = json!(op);
        let identity = digest(
            json!({"context":context,"bindings":bindings,"definition":"sha256:gate","issue":issue}),
        );
        let verification = digest(json!(verify));
        let facts = json!({"stage":{"type":"string","value":stage},
                "base_oid":{"type":"string","value":(class!="pre").then_some(&base)},
                "verified_oid":{"type":"string","value":(class!="pre").then_some(verified)},
                "published_oid":{"type":"string","value":passed.then_some(verified)}});
        let mut observation = json!({"protocol":"gate-v1","summary":summary,"facts":facts,
                "outcome":if passed {"satisfied"} else {"needs_attention"}});
        let mut attestations = json!({});
        if passed {
            let evidence = json!({"accepted_oid":accepted,"base_oid":base,"verified_oid":verified,
                    "published_oid":verified,"operation_id":operation,"verification":verification});
            let wrapped: serde_json::Map<_, _> = evidence
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), json!({"value":value,"type":"string"})))
                .collect();
            let reference = format!("attestation-{revision}");
            observation["receipt"] =
                json!({"bindings":bindings,"evidence":wrapped,"attestations":[reference]});
            attestations["branch:land"] = json!({"bindings":bindings,"evidence":evidence,"reference":reference,
                    "operation":{"id":operation,"stage":"published","identity":identity,"verification_result":0}});
        } else {
            attestations["branch:land"] = json!({"error":summary,"facts":facts});
        }
        if class != "pre" {
            save(
                &op.join("operation.json"),
                &json!({"stage":stage,"operation_id":operation,"identity":identity,"accepted_oid":accepted,
                    "base_oid":base,"verified_oid":verified,"combined_oid":verified,"published_oid":passed.then_some(verified),
                    "error":(!passed).then_some(summary),"verification_valid":true,"verification_result":0,"verification":verification,
                    "owned_locks":[{"path":root.join(".git/HEAD.lock"),"device":1,"inode":1},
                                   {"path":root.join(".git/index.lock"),"device":1,"inode":2}]}),
            );
        }
        event(revision, issue, "wait", json!({"wait_id":wait}));
        event(
            revision + 1,
            issue,
            "note",
            json!({"gate_attempt":{"wait_id":wait,"attempt_id":attempt,"started_at":AT}}),
        );
        db.execute("INSERT INTO gate_result VALUES (?1,?2,?3,?4,?5)",rusqlite::params![result,wait,attempt,AT,json!({
                "result_id":result,"wait_id":wait,"attempt_id":attempt,"started_at":AT,"finished_at":AT,"last_checked_at":AT,"accepted":accepted_snapshot,
                "evidence":{"kind":"observation","observation":observation},"attestations":attestations}).to_string()]).unwrap();
        event(
            revision + 2,
            issue,
            "note",
            json!({"gate_disposition":{"result_id":result,"disposition":if passed {"passed"} else {"woken"},"claim":claim}}),
        );
    }
    event(
        33,
        "web-4kq",
        "note",
        json!({"body":"Observed the partial checkout change without publication"}),
    );
    event(
        34,
        "web-4kq",
        "note",
        json!({"body":"Reversed the duplicate files; index and checkout verified clean"}),
    );
    event(
        43,
        "app-4kq",
        "note",
        json!({"body":"Read-tree stopped before ref update; checkout clean; no retry"}),
    );
    event(44, "app-4kq", "close", json!({"reason":"abandoned"}));
    drop(db);
}

impl Fixture {
    fn new() -> Self {
        let env = publication_env();
        let root = project(env.dir.path(), "legacy-publication", false);
        git(&root, &["init", "-q", "-b", "main"]);
        let tracker = root.join(".trk");
        seed_history(&env, &root, &tracker);

        let report = plan(&env, &[&root], "no-review");
        let blockers = report["blockers"].as_array().unwrap();
        assert_eq!(blockers.len(), 3, "{blockers:?}");
        assert!(
            blockers
                .iter()
                .any(|b| b.as_str().unwrap().contains("missing publication journal"))
        );
        let source = source(&report, &root)["token"].as_str().unwrap();
        let reviews = [(PRE,"pre_journal_stop",Some(LATER),vec![]), (SUPERSEDED,"superseded_failure",Some(LATER),vec![33,34]),
            (ABANDONED,"abandoned_failure",None,vec![43])].map(|(id,disposition,later,notes)| json!({
            "source":source,"wait_id":id,"disposition":disposition,"later_wait_id":later,"effect_notes":notes,
            "reviewer":"operator@example.test","reason":"Compared the pinned broker, original result, and checkout evidence"}));
        let review = env.dir.path().join("publication.json");
        let mut fixture = Self {
            env,
            root,
            tracker,
            review,
            manifest: json!({"format":1,"entries":reviews}),
        };
        let probe = fixture.plan("probe");
        assert_eq!(probe["status"], "inspection_only");
        for row in fixture.manifest["entries"].as_array_mut().unwrap() {
            let id = row["wait_id"].as_str().unwrap();
            let report = Self::reviewed(&fixture.root, &probe, id);
            assert_eq!(report["disposition"], "unapproved_or_changed", "{probe}");
            row["evidence_sha256"] = report["evidence_sha256"].clone();
        }
        fixture
    }

    fn plan(&self, name: &str) -> Value {
        save(&self.review, &self.manifest);
        self.env.ok(&[
            "import",
            "plan",
            self.root.to_str().unwrap(),
            "--publication-review",
            self.review.to_str().unwrap(),
            "--output",
            self.env.dir.path().join(name).to_str().unwrap(),
        ])
    }

    fn reviewed<'a>(root: &Path, report: &'a Value, wait: &str) -> &'a Value {
        let source = source(report, root);
        &source["files"]["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|value| value["terminal_review"]["review"]["wait_id"] == wait)
            .unwrap_or_else(|| panic!("{}", report["blockers"]))["terminal_review"]
    }

    fn operation(&self, wait: &str, file: &str) -> PathBuf {
        self.tracker.join("checks/operations").join(wait).join(file)
    }

    fn sql(&self, sql: &str) {
        Connection::open(self.tracker.join("trk.db"))
            .unwrap()
            .execute_batch(sql)
            .unwrap();
    }
}

#[test]
fn reviewed_terminal_attempts_archive_without_replay_and_detect_boundary_drift() {
    let f = Fixture::new();
    let before = snapshot(&f.tracker);
    let tip = git(&f.root, &["rev-parse", "HEAD"]);
    let report = f.plan("approved");
    assert_eq!(report["status"], "review", "{}", report["blockers"]);
    for wait in [PRE, SUPERSEDED, ABANDONED] {
        assert_eq!(
            Fixture::reviewed(&f.root, &report, wait)["disposition"],
            "archived_terminal_failure"
        );
    }
    let file = f.env.dir.path().join("approved/plan.json");
    let file = file.to_str().unwrap();
    let journal = f.operation(SUPERSEDED, "operation.json");
    let bytes = fs::read(&journal).unwrap();
    fs::write(&journal, [bytes.as_slice(), b"\n"].concat()).unwrap();
    f.env.err(&["import", "apply", file], 4, "invalid_state");
    fs::write(&journal, &bytes).unwrap();
    f.env.ok(&["import", "apply", file]);
    let archive = f.env.dir.path().join("approved/build");
    assert_eq!(
        fs::read(archive.join("blobs").join(hash(&bytes))).unwrap(),
        bytes
    );
    assert!(archive.join("blobs").join(hash(&[])).is_file());
    let token = source(&report, &f.root)["token"].as_str().unwrap();
    let archived = Connection::open(archive.join(format!("{token}.sqlite"))).unwrap();
    let no_receipt: bool = archived.query_row("SELECT json_extract(snapshot,'$.evidence.observation.receipt') IS NULL FROM gate_result WHERE wait_id=?1", [SUPERSEDED], |row| row.get(0)).unwrap();
    assert!(no_receipt);
    let manifest = fs::read(&f.review).unwrap();
    fs::write(&f.review, [manifest.as_slice(), b"\n"].concat()).unwrap();
    f.env.err(&["import", "verify", file], 4, "invalid_state");
    fs::write(&f.review, manifest).unwrap();
    f.env.ok(&["import", "verify", file]);
    let stray = f.root.join("possible-partial-publication");
    fs::write(&stray, "unexpected worktree change").unwrap();
    let error = f.env.err(&["import", "activate", file], 4, "invalid_state");
    assert!(
        error
            .to_string()
            .contains("primary index or checkout has unresolved effects"),
        "{error}"
    );
    assert!(f.tracker.join("trk.db").is_file());
    fs::remove_file(stray).unwrap();
    f.env.ok(&["import", "verify", file]);
    assert_eq!(before, snapshot(&f.tracker));
    assert_eq!(tip, git(&f.root, &["rev-parse", "HEAD"]));
    assert!(!f.env.dir.path().join("verification-must-not-run").exists());
    commit(&f.root, "base moved after review");
    let error = f.env.err(&["import", "activate", file], 4, "invalid_state");
    assert!(error.to_string().contains("input drift"), "{error}");
    assert!(f.tracker.join("trk.db").is_file());
}

#[test]
fn review_rejects_swapped_or_incomplete_history_and_unexpected_files() {
    let mut f = Fixture::new();
    git(
        &f.root,
        &["config", "--local", "filter.unsafe.clean", "cat"],
    );
    let filtered = f.plan("checkout-filter");
    assert_eq!(filtered["status"], "inspection_only");
    assert!(
        filtered["blockers"]
            .to_string()
            .contains("cannot inspect checkout with configured filters"),
        "{filtered}"
    );
    git(
        &f.root,
        &["config", "--local", "--unset", "filter.unsafe.clean"],
    );
    f.manifest["entries"][0]["later_wait_id"] = json!(ANOTHER);
    assert!(
        f.plan("different-receipt")["blockers"]
            .to_string()
            .contains("unapproved or changed")
    );
    f.manifest["entries"][0]["later_wait_id"] = json!(LATER);
    f.manifest["entries"][1]["source"] = json!("other-source");
    assert!(
        f.plan("wrong-source")["blockers"]
            .to_string()
            .contains("does not match a selected source")
    );
    f.manifest["entries"][1]["source"] = f.manifest["entries"][0]["source"].clone();
    f.manifest["entries"][1]["effect_notes"] = json!([33]);
    assert!(
        f.plan("missing-repair")["blockers"]
            .to_string()
            .contains("both incident and repair")
    );
    f.manifest["entries"][1]["effect_notes"] = json!([33, 34]);
    let extra = f.operation(PRE, "unexpected");
    symlink("operation.lock", &extra).unwrap();
    assert!(
        f.plan("extra-file")["blockers"]
            .to_string()
            .contains("unexpected publication directory")
    );
    fs::remove_file(extra).unwrap();
    let lock = f.operation(PRE, "operation.lock");
    fs::remove_file(&lock).unwrap();
    symlink(f.operation(LATER, "operation.lock"), &lock).unwrap();
    assert!(
        f.plan("linked-lock")["blockers"]
            .to_string()
            .contains("regular file")
    );
    fs::remove_file(&lock).unwrap();
    fs::write(&lock, []).unwrap();
    let guard = fs::File::open(&lock).unwrap();
    guard.try_lock().unwrap();
    assert!(
        f.plan("locked-operation")["blockers"]
            .to_string()
            .contains("publication operation is locked")
    );
    drop(guard);
    f.sql("UPDATE issue SET state='open', closed_at=NULL, close_reason=NULL WHERE id='app-4kq';");
    assert!(
        f.plan("open-issue")["blockers"]
            .to_string()
            .contains("still open or owned")
    );
    f.sql("UPDATE gate_result SET result_id='unacknowledged', snapshot=json_set(snapshot,'$.result_id','unacknowledged') WHERE result_id='result-20';");
    assert!(
        f.plan("missing-disposition")["blockers"]
            .to_string()
            .contains("missing durable gate disposition")
    );
    f.sql("UPDATE gate_result SET snapshot=json_set(snapshot,'$.evidence.observation.receipt.bindings',
        json((SELECT json_extract(snapshot,'$.evidence.observation.receipt.bindings') FROM gate_result WHERE result_id='result-70'))) WHERE result_id='result-60';");
    let blockers = f.plan("swapped-bindings")["blockers"].to_string();
    assert!(
        blockers.contains("receipt bindings differ from accepted context"),
        "{blockers}"
    );
}
