//! Offline import admission. Only the caller's guarded copier touches the original;
//! even read-only `SQLite` connections can create or change WAL companions.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};

use crate::error::{Code, Error, Result};
use crate::store::Store;

const PROJECT_BASE: i64 = 26;
const PROJECT_LATEST: i64 = 29;
const PROJECT_STEPS: [&str; 3] = [
    include_str!("migration_v27.sql"),
    include_str!("migration_v28.sql"),
    include_str!("migration_v29.sql"),
];

pub struct Snapshot {
    /// Query-only. A failed admission leaves the original project layout inspectable.
    pub conn: Connection,
    /// Storage version and digest before any forward migration.
    pub version: i64,
    pub fingerprint: String,
    pub blockers: Vec<String>,
    // Drop after the connection so SQLite closes its sidecars before cleanup.
    _scratch: tempfile::TempDir,
}

/// `copy` must take a consistent snapshot of the database and its companions
/// without opening `SQLite` on the input. `review` is the plan's private directory.
///
/// # Errors
/// Reports copy, backup, recovery, schema, migration and database failures.
pub fn inspect(
    path: &Path,
    project: bool,
    review: &Path,
    backup: Option<&Path>,
    copy: impl FnOnce(&Path, &Path) -> Result<()>,
) -> Result<Snapshot> {
    let scratch = tempfile::tempdir_in(review)?;
    let database = scratch.path().join("trk.db");
    copy(path, &database)?;
    // A hot rollback journal can refer to a super-journal by its original absolute
    // path. Never let SQLite attempt multi-database recovery from a detached copy.
    let journal = scratch.path().join("trk.db-journal");
    if journal.try_exists()? && journal.metadata()?.len() != 0 {
        return Err(Error::new(
            Code::Busy,
            format!(
                "{} has a rollback journal; complete recovery with a compatible trk before planning",
                path.display()
            ),
        ));
    }
    let mut conn = Connection::open_with_flags(&database, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA trusted_schema = OFF;")?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    admit_shape(&conn, path, project, version)?;
    let fingerprint = fingerprint(&conn, &database)?;
    let mut blockers = Vec::new();
    validate_rows(&conn, &mut blockers)?;
    // Save the admitted committed image at its *original* schema version.
    // Only SQLite's private WAL-aware copy is ever opened, never the source.
    if let Some(path) = backup {
        conn.backup("main", path, rusqlite::backup::NO_PROGRESS)?;
    }
    if project && version < PROJECT_LATEST {
        if version == PROJECT_BASE {
            let (unsupported, live): (bool, bool) =
                conn.query_row(include_str!("migration_v27_preflight.sql"), [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            if unsupported {
                blockers.push("schema 26 contains a pending named gate or unsupported wait evidence; preserve the evidence and resolve with the original trk before migration".into());
            }
            if live {
                blockers.push("schema 26 migration requires offline ownership; finish sessions and stop supervisors, workers and observers with the original trk before replanning".into());
            }
        }
        if blockers.is_empty() {
            // v27 replaces issue by name; SQLite must not rewrite other tables'
            // foreign keys to point to the temporary issue_v26 table.
            conn.pragma_update(None, "foreign_keys", false)?;
            let tx = conn.transaction()?;
            project_steps(&tx, version, PROJECT_LATEST)?;
            validate_rows(&tx, &mut blockers)?;
            if blockers.is_empty() {
                tx.pragma_update(None, "user_version", PROJECT_LATEST)?;
                tx.commit()?;
            } else {
                tx.rollback()?;
            }
        }
    }
    conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA query_only = ON;")?;
    Ok(Snapshot {
        conn,
        version,
        fingerprint,
        blockers,
        _scratch: scratch,
    })
}

fn fingerprint(conn: &Connection, database: &Path) -> Result<String> {
    // Hash committed pages, not the transient WAL salts, obsolete frames or SHM.
    // A checkpoint on the input between plans must not change the fingerprint.
    let busy: bool = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;
    if busy {
        return Err(Error::new(Code::Busy, "cannot checkpoint the review copy"));
    }
    let mut file = File::open(database)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 64 * 1024];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let mut fingerprint = String::with_capacity("sha256:".len() + 64);
    fingerprint.push_str("sha256:");
    data_encoding::HEXLOWER.encode_append(&hash.finalize(), &mut fingerprint);
    Ok(fingerprint)
}

fn project_steps(conn: &Connection, from: i64, to: i64) -> Result<()> {
    let invalid = || {
        Error::new(
            Code::UnsupportedDatabase,
            format!("unsupported migration range {from}..{to}"),
        )
    };
    let offset = |version: i64| {
        version
            .checked_sub(PROJECT_BASE)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(invalid)
    };
    let steps = PROJECT_STEPS
        .get(offset(from)?..offset(to)?)
        .ok_or_else(invalid)?;
    for sql in steps {
        conn.execute_batch(sql)?;
    }
    Ok(())
}

// Historical ALTER chains can order columns and foreign keys differently from
// consolidated DDL. Compare keyed structural metadata, including hidden columns,
// defaults and unique keys. Compare the actual SQL for views, indexes, triggers
// and FTS: in particular the only v27 -> v28 change is a trigger predicate.
const SHAPE: &str = r#"
    SELECT type || ' ' || name, tbl_name,
      CASE WHEN type = 'table' AND name NOT IN ('search', 'api_operation') AND name NOT GLOB 'schema25_*' THEN
        (SELECT json_group_array(json_array(name, type, "notnull", dflt_value, pk, hidden) ORDER BY name)
         FROM pragma_table_xinfo(s.name))
      ELSE sql END,
      CASE WHEN type = 'table' THEN
        (SELECT json_group_array(json_array("table", "from", "to", on_update, on_delete, "match")
                                 ORDER BY "from", "table", "to")
         FROM pragma_foreign_key_list(s.name))
      WHEN type = 'index' THEN
        (SELECT json_group_array(json_array(name, "desc", coll, "key") ORDER BY seqno)
         FROM pragma_index_xinfo(s.name)) END
    FROM sqlite_schema s
    WHERE name NOT GLOB 'sqlite_*' OR type = 'index'
    ORDER BY type, name"#;

// Build only from pinned definitions. The archive includes historical SQL as
// data; neither it nor any definition from the inspected file is executed.
fn archive_shape(expected: &Connection, watchers: bool) -> Result<()> {
    expected.execute_batch(include_str!("../tests/fixtures/schema25_archive.sql"))?;
    if watchers {
        expected.execute_batch(include_str!("../tests/fixtures/schema25_watchers.sql"))?;
    }
    let mut tables = expected
        .prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name GLOB 'schema25_*'")?;
    let names = tables
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<Vec<String>>>()?;
    for table in names {
        for action in ["INSERT", "UPDATE", "DELETE"] {
            let suffix = action.to_ascii_lowercase();
            expected.execute_batch(&format!(
                r#"CREATE TRIGGER "schema25_seal_{table}_{suffix}" BEFORE {action} ON "{table}" BEGIN SELECT RAISE(ABORT, 'schema25 migration history is immutable'); END;"#
            ))?;
        }
    }
    Ok(())
}

fn admit_shape(conn: &Connection, path: &Path, project: bool, version: i64) -> Result<()> {
    let unsupported = |reason: &str| {
        Error::new(
            Code::UnsupportedDatabase,
            format!(
                "{}: {reason}; preserve the database and use a compatible trk binary",
                path.display()
            ),
        )
    };
    let expected = Connection::open_in_memory()?;
    expected.execute_batch("PRAGMA temp_store = MEMORY; PRAGMA foreign_keys = OFF;")?;
    let archived = project
        && version >= 28
        && conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE name='schema25_accepted_wait'")?
            .exists([])?;
    if project {
        let application: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
        if !(PROJECT_BASE..=PROJECT_LATEST).contains(&version) || application != 0 {
            return Err(unsupported(&format!(
                "unsupported project SQLite storage version {version} or application ID {application}; expected project versions {PROJECT_BASE}..={PROJECT_LATEST}"
            )));
        }
        expected.execute_batch(include_str!("../tests/fixtures/schema_v26.sql"))?;
        project_steps(&expected, PROJECT_BASE, version)?;
        if archived {
            let watchers = conn
                .prepare("SELECT 1 FROM sqlite_schema WHERE name='schema25_check_watch'")?
                .exists([])?;
            archive_shape(&expected, watchers)?;
        }
    } else {
        Store::validate_upgrade(conn, path).map_err(|e| {
            Error::new(
                e.code(),
                format!("{e}; preserve the installation and use a compatible trk binary"),
            )
        })?;
        expected.execute_batch(include_str!("schema.sql"))?;
        if version >= 31 {
            expected.execute_batch(include_str!("migration_v31.sql"))?;
        }
        if version >= 32 {
            expected.execute_batch(include_str!("migration_v32.sql"))?;
        }
        if conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='queue_intake'")?
            .exists([])?
        {
            expected.execute_batch(crate::scheduler::INTAKE_SCHEMA)?;
        }
        // Receipts appear on the first API write. Match their pinned DDL
        // (including WITHOUT ROWID), never SQL supplied by the snapshot.
        if conn
            .prepare("SELECT 1 FROM sqlite_schema WHERE type='table' AND name='api_operation'")?
            .exists([])?
        {
            expected.execute_batch(crate::operation::RECEIPT_SCHEMA)?;
        }
        expected.execute_batch(&format!(
            "CREATE VIEW ready AS SELECT i.* FROM issue i WHERE {}",
            crate::query::ready_predicate()
        ))?;
    }
    let mut reference = expected.prepare(SHAPE)?;
    let mut actual = conn.prepare(SHAPE)?;
    let mut reference = reference.query([])?;
    let mut actual = actual.query([])?;
    loop {
        let wanted = reference.next()?;
        let found = actual.next()?;
        match (wanted, found) {
            (None, None) => return Ok(()),
            (Some(a), Some(b)) if a.get_ref(0)? == b.get_ref(0)? => {
                for (column, field) in [(1, "owner"), (2, "definition"), (3, "keys")] {
                    if a.get_ref(column)? != b.get_ref(column)? {
                        // The v25 ALTER chain used one space before AS body.
                        if archived
                            && column == 2
                            && a.get_ref(0)?.as_str() == Ok("view note")
                            && a.get::<_, String>(2)?.replace("   AS body", " AS body")
                                == b.get::<_, String>(2)?
                        {
                            continue;
                        }
                        return Err(unsupported(&format!(
                            "unsupported SQLite schema shape for version {version}: {} has an unexpected {field}",
                            a.get::<_, String>(0)?
                        )));
                    }
                }
            }
            _ => {
                let object = |row: Option<&rusqlite::Row<'_>>| {
                    row.map(|r| r.get::<_, String>(0)).transpose()
                };
                return Err(unsupported(&format!(
                    "unsupported SQLite schema shape for version {version}: expected {}, found {}",
                    object(wanted)?.as_deref().unwrap_or("end of schema"),
                    object(found)?.as_deref().unwrap_or("end of schema")
                )));
            }
        }
    }
}

fn validate_rows(conn: &Connection, blockers: &mut Vec<String>) -> Result<()> {
    let mut integrity = conn.prepare("PRAGMA integrity_check")?;
    for problem in integrity.query_map([], |r| r.get::<_, String>(0))? {
        let problem = problem?;
        if problem != "ok" {
            blockers.push(format!("SQLite integrity check failed: {problem}"));
        }
    }
    let mut foreign_keys = conn.prepare("PRAGMA foreign_key_check")?;
    let mut rows = foreign_keys.query([])?;
    while let Some(row) = rows.next()? {
        let table: String = row.get(0)?;
        let id: i64 = row.get(1)?;
        let parent: String = row.get(2)?;
        let key: i64 = row.get(3)?;
        blockers.push(format!(
            "foreign key violation: {table} row {id} references missing {parent} (key {key})"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::StoreOpts;

    // Fixtures are closed, single-file databases. Live WAL copies use the
    // CLI's guarded copier, not a second locking protocol in core.
    fn inspect_fixture(path: &Path, project: bool) -> Result<Snapshot> {
        let review = path.parent().unwrap().join("review");
        std::fs::create_dir_all(&review)?;
        inspect(path, project, &review, None, |from, to| {
            std::fs::copy(from, to)?;
            Ok(())
        })
    }

    fn project(path: &Path, version: i64) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
        conn.execute_batch(include_str!("../tests/fixtures/schema_v26.sql"))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO actor(id,kind,first_seen) VALUES ('human:a','human','2026-01-01');
             INSERT INTO issue(id,title,created_by,created_at,updated_at)
             VALUES ('app-111','First','human:a','2026-01-01','2026-01-01'),
                    ('app-222','Second','human:a','2026-01-01','2026-01-01');
             INSERT INTO dep VALUES ('app-111','app-222','human:a','2026-01-01');",
        )
        .unwrap();
        project_steps(&conn, PROJECT_BASE, version).unwrap();
        conn.pragma_update(None, "user_version", version).unwrap();
        conn
    }

    #[test]
    fn forward_steps_preserve_project_edges_and_hash_the_original_copy() {
        let dir = tempfile::tempdir().unwrap();
        for version in 26..=29 {
            let path = dir.path().join(format!("v{version}.db"));
            drop(project(&path, version));
            let bytes = std::fs::read(&path).unwrap();
            let snapshot = inspect_fixture(&path, true).unwrap();
            assert_eq!(snapshot.version, version);
            assert!(snapshot.blockers.is_empty(), "{:?}", snapshot.blockers);
            assert_eq!(
                snapshot.fingerprint,
                format!(
                    "sha256:{}",
                    data_encoding::HEXLOWER.encode(&Sha256::digest(&bytes))
                )
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            let blocked: String = snapshot
                .conn
                .query_row(
                    "SELECT d.dst FROM dep d JOIN issue i ON i.id = d.src
                     WHERE i.id = 'app-111' AND d.dst NOT IN (SELECT id FROM ready)
                       AND NOT EXISTS (SELECT 1 FROM worker_rex_destination)",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(blocked, "app-222");
            assert_eq!(
                snapshot
                    .conn
                    .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
                    .unwrap(),
                29
            );
        }
    }

    #[test]
    fn blocked_v26_keeps_live_ownership_and_legacy_wait_evidence_visible() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.db");
        project(&path, 26)
            .execute_batch(
                "UPDATE issue SET state='waiting', waiting_check='legacy' WHERE id='app-111';
                 UPDATE queue_setting SET enabled=1;",
            )
            .unwrap();
        let snapshot = inspect_fixture(&path, true).unwrap();
        assert!(
            snapshot
                .blockers
                .iter()
                .any(|b| b.contains("wait evidence"))
        );
        assert!(snapshot.blockers.iter().any(|b| b.contains("ownership")));
        let evidence: (String, bool, i64) = snapshot
            .conn
            .query_row(
                "SELECT waiting_check, enabled, user_version
                 FROM issue, queue_setting, pragma_user_version WHERE issue.id='app-111'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(evidence, ("legacy".into(), true, 26));
    }

    #[test]
    fn dangling_dependencies_and_invalid_rows_are_not_normalized_away() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.db");
        project(&path, 26)
            .execute_batch(
                "UPDATE dep SET src='missing-111';
                 PRAGMA ignore_check_constraints=ON;
                 UPDATE issue SET priority='unknown' WHERE id='app-222';",
            )
            .unwrap();
        let snapshot = inspect_fixture(&path, true).unwrap();
        assert!(snapshot.blockers.iter().any(|b| b.contains("integrity")));
        assert!(snapshot.blockers.iter().any(|b| b.contains("dep row")));
        let src: String = snapshot
            .conn
            .query_row("SELECT src FROM dep", [], |r| r.get(0))
            .unwrap();
        assert_eq!(src, "missing-111");
    }

    #[test]
    fn rejects_receipts_with_an_incompatible_primary_key_layout() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("installation.db");
        let store = Store::install(&path, StoreOpts::default())?;
        store.conn().execute_batch(
            "CREATE TABLE api_operation (id BLOB PRIMARY KEY NOT NULL, binding BLOB NOT NULL, response TEXT)",
        )?;
        drop(store);
        let err = inspect_fixture(&path, false).err().unwrap();
        assert_eq!(err.code(), Code::UnsupportedDatabase);
        assert!(err.message().contains("api_operation"));
        Ok(())
    }

    #[test]
    fn rejects_restamped_project_and_damaged_installation_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project.db");
        project(&path, 27)
            .pragma_update(None, "user_version", 28)
            .unwrap();
        let err = inspect_fixture(&path, true).err().unwrap();
        assert!(err.to_string().contains("issue_fts_update"));
        assert_eq!(err.code(), Code::UnsupportedDatabase);

        let path = dir.path().join("installation.db");
        drop(Store::install(&path, StoreOpts::default()).unwrap());
        assert_eq!(
            inspect_fixture(&path, false).unwrap().blockers,
            Vec::<String>::new()
        );
        assert!(inspect_fixture(&path, true).is_err());
        Connection::open(&path)
            .unwrap()
            .execute_batch("ALTER TABLE dep ADD COLUMN unrecognized TEXT;")
            .unwrap();
        let err = inspect_fixture(&path, false).err().unwrap();
        assert!(err.to_string().contains("table dep"));
    }
}
