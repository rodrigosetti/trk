use super::*;
use rusqlite::{Connection, config::DbConfig};
use std::fs;

struct Migration {
    env: Env,
    old: PathBuf,
    review: PathBuf,
    token: String,
}

impl Migration {
    fn new() -> Self {
        let env = Env::new();
        env.create(&["Existing", "--id", "01234"]);
        let root = env.dir.path().canonicalize().unwrap();
        let old = root.join("project/.trk");
        fs::create_dir_all(old.join("sessions/done")).unwrap();
        fs::write(old.join("sessions/done/transcript"), b"archived evidence").unwrap();
        let db = Connection::open(old.join("trk.db")).unwrap();
        db.execute_batch(include_str!(
            "../../../trk-core/tests/fixtures/schema_v26.sql"
        ))
        .unwrap();
        db.execute_batch("PRAGMA user_version=26; PRAGMA journal_mode=WAL;
            INSERT INTO actor(id,kind,first_seen) VALUES ('human:a','human','2026-01-01');
            INSERT INTO issue(id,title,state,closed_at,close_reason,created_by,created_at,updated_at)
            VALUES ('old-123','From WAL','closed','2026-01-01','done','human:a','2026-01-01','2026-01-01');").unwrap();
        db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
            .unwrap();
        drop(db);
        let review = root.join("review");
        let data = env.ok(&[
            "import",
            "plan",
            old.to_str().unwrap(),
            "--output",
            review.to_str().unwrap(),
        ]);
        assert_eq!(data["status"], "review", "{}", data["blockers"]);
        let token = data["sources"][0]["token"].as_str().unwrap().to_owned();
        Self {
            env,
            old,
            review,
            token,
        }
    }

    fn step(&self, op: &str) -> Value {
        self.env.ok(&[
            "import",
            op,
            self.review.join("plan.json").to_str().unwrap(),
        ])
    }
}

#[test]
fn rollback_restores_original_wal_and_destination_without_partial_publication() {
    let m = Migration::new();
    let e = &m.env;
    let plan = m.review.join("plan.json");
    let path = plan.to_str().unwrap();
    let before = upgrade::snapshot(&m.old);
    let dest = fs::read(e.trk_dir().join("trk.db")).unwrap();
    assert!(before.contains_key(Path::new("trk.db-wal")));
    // A process dying during build leaves only private scratch, no receipt.
    fs::create_dir(m.review.join(".building-interrupted")).unwrap();
    e.err(&["import", "activate", path], 4, "invalid_state");
    m.step("apply");
    e.err(&["import", "activate", path], 4, "invalid_state");
    let build = m.review.join("build");
    assert!(!build.join("home-version").exists());
    assert!(!build.join("trk.db").exists());
    let archive = Connection::open_with_flags(
        build.join(format!("{}.sqlite", m.token)),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        archive
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        26
    );
    assert_eq!(
        archive
            .query_row("SELECT title FROM issue", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "From WAL"
    );
    drop(archive);
    let files: Value =
        serde_json::from_slice(&fs::read(build.join("files.json")).unwrap()).unwrap();
    let transcript = m.old.join("sessions/done/transcript");
    let key = files[transcript.to_str().unwrap()]["sha256"]
        .as_str()
        .unwrap();
    assert_eq!(
        fs::read(build.join("blobs").join(key)).unwrap(),
        b"archived evidence"
    );
    m.step("verify");
    e.err(
        &["--as", "agent:omp:fixture", "import", "activate", path],
        5,
        "not_permitted",
    );
    let busy = fs::File::open(e.trk_dir().join("home-version")).unwrap();
    busy.lock_shared().unwrap();
    e.err(&["import", "activate", path], 5, "busy");
    drop(busy);
    assert_eq!(upgrade::snapshot(&m.old), before);
    m.step("activate");
    assert!(!m.old.join("trk.db").exists());
    assert!(!m.old.join("trk.db-wal").exists());
    let id = e.ok(&["import", "lookup", "old-123"]);
    assert_eq!(
        e.ok(&["show", id["id"].as_str().unwrap()])["title"],
        "From WAL"
    );
    // Simulate a crash after publishing but before durable acknowledgement.
    let mut journal: Value =
        serde_json::from_slice(&fs::read(m.review.join("journal.json")).unwrap()).unwrap();
    let marker = json!({"plan":plan,"digest":journal["plan"]});
    journal["phase"] = json!("prepared");
    journal["activated"] = Value::Null;
    fs::write(m.review.join("journal.json"), journal.to_string()).unwrap();
    fs::write(
        e.trk_dir().join(".import-maintenance.json"),
        marker.to_string(),
    )
    .unwrap();
    e.err(
        &["note", "01234", "must not cross maintenance"],
        4,
        "invalid_state",
    );
    assert_eq!(m.step("rollback")["status"], "rolled_back");
    assert_eq!(fs::read(e.trk_dir().join("trk.db")).unwrap(), dest);
    assert_eq!(upgrade::snapshot(&m.old), before);
    e.err(&["import", "lookup", "old-123"], 3, "not_found");
    assert_eq!(e.ok(&["show", "01234"])["title"], "Existing");
}

#[test]
fn rollback_after_writes_freezes_and_preserves_both_histories() {
    let m = Migration::new();
    for op in ["apply", "verify", "activate"] {
        m.step(op);
    }
    let e = &m.env;
    e.ok(&["note", "01234", "after activation"]);
    let path = m.review.join("plan.json");
    let error = e.err(
        &["import", "rollback", path.to_str().unwrap()],
        4,
        "invalid_state",
    );
    let backup = Connection::open(error["backup"].as_str().unwrap()).unwrap();
    let note: String = backup
        .query_row(
            "SELECT json_extract(payload,'$.body') FROM event WHERE issue_id='01234' AND op='note'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(note, "after activation");
    assert!(!m.old.join("trk.db").exists());
    e.err(&["note", "01234", "frozen"], 4, "invalid_state");
    e.err(
        &[
            "--as",
            "agent:omp:fixture",
            "import",
            "keep",
            path.to_str().unwrap(),
        ],
        5,
        "not_permitted",
    );
    m.step("keep");
    assert_eq!(
        e.ok(&["show", "01234", "--with", "notes"])["notes"][0]["body"],
        "after activation"
    );
    assert_eq!(e.ok(&["import", "lookup", "old-123"])["source"], m.token);
}

#[test]
fn evidence_drift_stops_cutover_and_intact_originals_can_be_restored() {
    let m = Migration::new();
    let e = &m.env;
    let plan = m.review.join("plan.json");
    let path = plan.to_str().unwrap();
    let transcript = m.old.join("sessions/done/transcript");
    m.step("apply");
    m.step("verify");
    fs::write(&transcript, "changed after verification").unwrap();
    e.err(&["import", "activate", path], 4, "invalid_state");
    assert!(m.old.join("trk.db").is_file());
    fs::write(transcript, "archived evidence").unwrap();
    m.step("activate");
    let retired = fs::read_dir(&m.old)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".trk.db-wal-before-")
        })
        .unwrap();
    let bytes = fs::read(&retired).unwrap();
    fs::write(&retired, b"changed").unwrap();
    e.err(&["import", "rollback", path], 4, "invalid_state");
    assert!(!m.old.join("trk.db").exists());
    fs::write(&retired, &bytes).unwrap();
    assert_eq!(m.step("rollback")["status"], "rolled_back");
    assert_eq!(fs::read(m.old.join("trk.db-wal")).unwrap(), bytes);
    assert_eq!(e.ok(&["list"])[0]["id"], "01234");
}
