use super::*;
use crate::{Store, StoreOpts, import_snapshot};

#[test]
fn import_verifies_durable_api_results_even_when_counts_match() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let path = temp.path().join("destination");
    let mut store = Store::install(&path, StoreOpts::default())?;
    store.operation::<()>(
        "human:owner@example.org",
        uuid::Uuid::new_v4(),
        &"note",
        |_| Ok(()),
        |_| {
            Ok(crate::operation::Outcome::Recorded(
                serde_json::json!({"seq":1}),
            ))
        },
    )?;
    drop(store);
    let copy = temp.path().join("candidate");
    std::fs::copy(&path, &copy)?;
    let destination = Connection::open(&path)?;
    let candidate = Connection::open(&copy)?;
    let plan = translate(&destination, &[])?;
    verify(&candidate, &destination, &[], &plan)?;
    candidate.execute("UPDATE api_operation SET response=NULL", [])?;
    let err = verify(&candidate, &destination, &[], &plan).unwrap_err();
    assert_eq!(err.code(), Code::InvalidState);
    assert!(err.message().contains("api_operation"));
    Ok(())
}

// A terminal and a matching agent ID are ordinarily enough for chat resume.
// Neither that route nor the human session list may adopt archived evidence.
#[test]
fn imported_manual_wait_is_history_even_for_the_same_actor() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let project = temp.path().join("project.sqlite");
    let db = Connection::open(&project)?;
    db.execute_batch(include_str!("../../tests/fixtures/schema_v26.sql"))?;
    db.execute_batch(r#"
        PRAGMA user_version=26;
        INSERT INTO harness VALUES('omp');
        INSERT INTO actor(id,kind,harness,first_seen) VALUES('agent:omp:old','agent','omp','2026-12-01');
        INSERT INTO issue(id,state,title,waiting_reason,created_by,created_at,updated_at)
          VALUES('old-1','waiting','Policy','Choose','agent:omp:old','2026-12-01','2026-12-01');
        INSERT INTO claim(id,issue_id,actor,claimed_at,terminal,released_at,release_reason)
          VALUES(90,'old-1','agent:omp:old','2026-12-01','tty','2026-12-02','waiting');
        INSERT INTO event VALUES
          (92,'old-1','agent:omp:old','2026-12-02','wait','{"wait_id":"old-wait"}'),
          (93,'old-1','agent:omp:old','2026-12-02','release','{"claim":90,"reason":"waiting"}');
        INSERT INTO accepted_wait VALUES('old-wait','old-1',93,90,
          '{"kind":"manual","wait_id":"old-wait","revision":93,"accepted_at":"2026-12-02T00:00:00Z","pending_work":"Choose","obligations":{}}');
    "#)?;
    drop(db);
    let snapshot = import_snapshot::inspect(&project, true, temp.path(), None, |src, dst| {
        std::fs::copy(src, dst)?;
        Ok(())
    })?;
    let sources = [Source {
        token: "old",
        root: temp.path(),
        db: &snapshot.conn,
        fingerprint: &snapshot.fingerprint,
        inputs: "settings",
        checkout: None,
    }];
    let destination = Store::install(&temp.path().join("destination"), StoreOpts::default())?;
    let path = temp.path().join("candidate");
    drop(Store::install(&path, StoreOpts::default())?);
    let mut candidate = Connection::open(&path)?;
    let plan = translate(destination.conn(), &sources)?;
    apply(&mut candidate, &sources, &plan)?;
    verify(&candidate, destination.conn(), &sources, &plan)?;
    let id = &plan.mappings["old"]["issue"]["old-1"];
    let mut store = Store::open(&path, StoreOpts::default())?;
    store.read(None, |ctx| {
        assert!(ctx.session_claim(id)?.is_none());
        assert!(ctx.runs()?.is_empty());
        let wait = ctx.accepted_wait(id)?.unwrap();
        assert_eq!(wait.pending_work, "Choose");
        assert_eq!(wait.original_claim.unwrap().id, ctx.claims(id)?[0].id);
        Ok(())
    })?;
    let error = store
        .write("agent:omp:old", false, |ctx| ctx.resume_chat(id, "Proceed"))
        .unwrap_err();
    assert_eq!(error.code(), Code::NotPermitted);

    // Counts, integrity, readiness and search still agree after this drift.
    candidate.execute(
        "UPDATE issue SET waiting_reason='Changed' WHERE id=?1",
        [id],
    )?;
    let error = verify(&candidate, destination.conn(), &sources, &plan).unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    assert!(error.message().contains("issue"));
    Ok(())
}
