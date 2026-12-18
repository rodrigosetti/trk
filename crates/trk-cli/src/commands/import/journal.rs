//! The home is the serialization point. Each original stays on its own volume;
//! a durable intent precedes the first rename. Recovery works backwards by
//! physical identity, including a crash between a rename and a directory sync.
use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trk_core::{Code, Error, Result, import_snapshot};

use super::candidate::{Plan, read};
use super::{DB_NAME, archive, identity, invalid, show_snapshot};
use crate::env::tracker_home;
use crate::render::Out;
use crate::{Cmd, ImportCmd};

const MARKER: &str = ".import-maintenance.json";
const COMPANIONS: &[&str] = &["trk.db-wal", "trk.db-shm", "trk.db-journal"];

/// Keep ordinary clients from crossing a cutover between admission and write.
/// A crash drops the advisory lock, not the persistent maintenance interlock.
pub(crate) fn guard(cmd: &Cmd) -> Result<Option<File>> {
    let dir = tracker_home()?.dir;
    if !dir.is_dir() {
        return Ok(None);
    }
    // The layout marker survives database and config replacement. The home
    // directory itself is already locked exclusively by install and upgrade.
    let version = dir.join(crate::env::HOME_VERSION);
    let file = match File::open(version) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound && !present(&dir.join(MARKER))? => {
            return Ok(None);
        }
        Err(e) => return Err(e.into()),
    };
    let recovery = matches!(
        cmd,
        Cmd::Import {
            cmd: ImportCmd::Rollback { .. } | ImportCmd::Keep { .. }
        }
    );
    let exclusive = recovery
        || matches!(
            cmd,
            Cmd::Import {
                cmd: ImportCmd::Activate { .. }
            }
        );
    let lock = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    lock.map_err(|_| {
        Error::new(
            Code::Busy,
            "installation in use; exclusive offline maintenance requires all clients to stop",
        )
    })?;
    let marker = dir.join(MARKER);
    if !recovery && present(&marker)? {
        return Err(invalid(format!("offline import requires recovery; inspect {}",marker.display()))
            .with_hint("run `trk import rollback PLAN` to restore, or `trk import keep PLAN` only to retain a frozen post-write database"));
    }
    Ok(Some(file))
}

fn present(path: &Path) -> Result<bool> {
    match path.symlink_metadata() {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn sync_parent(path: &Path) -> Result<()> {
    File::open(super::parent(path)?)?.sync_all()?;
    Ok(())
}

pub(super) fn atomic(path: &Path, value: &impl Serialize) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(super::parent(path)?)?;
    serde_json::to_writer_pretty(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    sync_parent(path)
}

fn publish(from: &Path, path: &Path, expected: &str) -> Result<()> {
    // Never rename across volumes. The review keeps the verified candidate.
    let mut local = tempfile::NamedTempFile::new_in(super::parent(path)?)?;
    io::copy(&mut File::open(from)?, &mut local)?;
    local.as_file().sync_all()?;
    if archive::hash(local.path())? != expected {
        return Err(invalid("staged file changed during activation"));
    }
    local.persist_noclobber(path).map_err(|e| e.error)?;
    sync_parent(path)
}

fn move_local(from: &Path, to: &Path) -> Result<()> {
    if present(to)? {
        return Err(invalid(format!("refusing to overwrite {}", to.display())));
    }
    fs::rename(from, to)?;
    sync_parent(to)
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Prepared,
    Active,
    Restoring,
    Restored,
    Frozen,
    Kept,
}

#[derive(Serialize, Deserialize)]
struct Original {
    path: PathBuf,
    identity: String,
    sha256: String,
    // Only configuration is replaced in place. Database publication happens last.
    conversion: Option<(String, String)>,
}

#[derive(Serialize, Deserialize)]
struct Journal {
    plan: String,
    phase: Phase,
    originals: Vec<Original>,
    fingerprint: String,
    activated: Option<String>,
    frozen: Option<String>,
}

impl Journal {
    fn load(plan: &Plan) -> Result<Self> {
        let journal: Self = serde_json::from_value(read(&plan.dir.join("journal.json"))?)?;
        if journal.plan != plan.id {
            return Err(invalid("journal does not match this plan"));
        }
        Ok(journal)
    }

    fn save(&self, plan: &Plan) -> Result<()> {
        atomic(&plan.dir.join("journal.json"), self)
    }

    fn sibling(&self, path: &Path, kind: &str) -> Result<PathBuf> {
        Ok(path.with_file_name(format!(
            ".{}-{kind}-{}",
            super::file_name(path)?.to_string_lossy(),
            &self.plan[7..31]
        )))
    }

    fn add(
        &mut self,
        path: PathBuf,
        conversion: Option<(String, String)>,
        capture: &super::Capture,
    ) -> Result<()> {
        let meta = path.symlink_metadata()?;
        if !meta.is_file()
            || meta.nlink() != 1
            || path.canonicalize()? != path
            || present(&self.sibling(&path, "before")?)?
        {
            return Err(invalid(format!(
                "unsafe or already retired path: {}",
                path.display()
            )));
        }
        let sha256 = match capture.originals.get(&path) {
            Some(hash) => hash.clone(),
            None => archive::hash(&path)?,
        };
        self.originals.push(Original {
            identity: identity(&path)?,
            path,
            conversion,
            sha256,
        });
        Ok(())
    }

    fn database(&mut self, db: &Path, capture: &super::Capture) -> Result<()> {
        self.add(db.to_owned(), None, capture)?;
        for name in COMPANIONS {
            let path = db.with_file_name(name);
            if present(&path)? {
                self.add(path, None, capture)?;
            }
        }
        Ok(())
    }

    fn retire(&self, plan: &Plan) -> Result<()> {
        for original in &self.originals {
            let path = &original.path;
            if identity(path)? != original.identity {
                return Err(invalid("input replaced during activation"));
            }
            move_local(path, &self.sibling(path, "before")?)?;
            if let Some((name, hash)) = &original.conversion {
                publish(&plan.build().join(name), path, hash)?;
            }
        }
        Ok(())
    }

    fn check_originals(&self) -> Result<()> {
        for original in &self.originals {
            let saved = self.sibling(&original.path, "before")?;
            let path = if present(&saved)? {
                &saved
            } else {
                &original.path
            };
            if !path.symlink_metadata()?.is_file()
                || identity(path)? != original.identity
                || archive::hash(path)? != original.sha256
            {
                return Err(invalid(format!(
                    "cannot restore changed original: {}",
                    path.display()
                )));
            }
        }
        Ok(())
    }

    fn restore(&self) -> Result<()> {
        for original in self.originals.iter().rev() {
            let path = &original.path;
            let saved = self.sibling(path, "before")?;
            if !present(&saved)? {
                if identity(path)? != original.identity {
                    return Err(invalid(format!(
                        "original missing or changed: {}",
                        path.display()
                    )));
                }
                continue;
            }
            if identity(&saved)? != original.identity {
                return Err(invalid(format!(
                    "retired file replaced: {}",
                    saved.display()
                )));
            }
            if present(path)? {
                let Some((_, expected)) = &original.conversion else {
                    return Err(invalid(format!(
                        "conflicting file at {}; reconcile before retrying",
                        path.display()
                    )));
                };
                if !path.symlink_metadata()?.is_file() || archive::hash(path)? != *expected {
                    return Err(invalid(format!(
                        "configuration changed after cutover: {}",
                        path.display()
                    )));
                }
                move_local(path, &self.sibling(path, "after")?)?;
            }
            move_local(&saved, path)?;
        }
        Ok(())
    }
}

fn maintenance(plan: &Plan) -> Result<()> {
    let marker = plan.home.join(MARKER);
    let intent = json!({"plan":plan.dir.join("plan.json"), "digest":plan.id});
    if present(&marker)? {
        if read(&marker)? != intent {
            return Err(invalid("another import owns maintenance; use its plan"));
        }
        Ok(())
    } else {
        atomic(&marker, &intent)
    }
}

fn finish(plan: &Plan, journal: &Journal, status: &str) -> Result<Out> {
    journal.save(plan)?;
    let marker = plan.home.join(MARKER);
    fs::remove_file(&marker)?;
    sync_parent(&marker)?;
    Ok(plan.outcome(status))
}

pub(super) fn completed(plan: &Plan) -> Result<bool> {
    if !present(&plan.dir.join("journal.json"))? {
        return Ok(false);
    }
    let journal = Journal::load(plan)?;
    if !matches!(journal.phase, Phase::Active | Phase::Kept) {
        return Err(invalid(
            "interrupted or restored import; finish rollback and create a fresh review",
        ));
    }
    let snapshot = import_snapshot::inspect(
        &plan.home.join(DB_NAME),
        false,
        &plan.dir,
        None,
        show_snapshot::copy,
    )?;
    for source in plan.sources()? {
        let token = source["token"]
            .as_str()
            .ok_or_else(|| invalid("missing source token"))?;
        let database = source["database"]
            .as_str()
            .ok_or_else(|| invalid("missing source path"))?;
        let recorded: bool = snapshot.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM import_source WHERE token=?1 AND fingerprint=?2)",
            rusqlite::params![token, source["fingerprint"].as_str()],
            |r| r.get(0),
        )?;
        if !recorded || present(Path::new(database))? {
            return Err(invalid(
                "previous import diverged; reconcile the ledger and retired sources",
            ));
        }
    }
    Ok(true)
}

pub(super) fn activate(plan: &Plan, verified: &Value, capture: &super::Capture) -> Result<Out> {
    let mut journal = Journal {
        plan: plan.id.clone(),
        phase: Phase::Prepared,
        originals: Vec::new(),
        fingerprint: super::text(verified, "fingerprint")?.to_owned(),
        activated: None,
        frozen: None,
    };
    let hashes = &verified["build"]["sha256"];
    let candidate_hash = super::text(hashes, "candidate.sqlite")?;
    for source in plan.sources()? {
        let db = Path::new(super::text(source, "database")?);
        journal.database(db, capture)?;
        let config = format!("{}.toml", super::text(source, "token")?);
        if let Some(expected) = hashes[&config].as_str() {
            journal.add(
                db.with_file_name("config.toml"),
                Some((config, expected.into())),
                capture,
            )?;
        }
    }
    let db = plan.home.join(DB_NAME);
    journal.database(&db, capture)?;
    journal.save(plan)?;
    maintenance(plan)?;
    journal.retire(plan)?;
    publish(&plan.build().join("candidate.sqlite"), &db, candidate_hash)?;
    journal.activated = Some(identity(&db)?);
    journal.phase = Phase::Active;
    finish(plan, &journal, "activated")
}

pub(super) fn recover(plan: &Plan, keep: bool) -> Result<Out> {
    let mut journal = Journal::load(plan)?;
    let db = plan.home.join(DB_NAME);
    if matches!(journal.phase, Phase::Restored | Phase::Kept) {
        let status = if journal.phase == Phase::Restored {
            "rolled_back"
        } else {
            "kept"
        };
        if present(&plan.home.join(MARKER))? {
            maintenance(plan)?;
            return finish(plan, &journal, status);
        }
        return Ok(plan.outcome(status));
    }
    if keep && journal.phase != Phase::Frozen {
        return Err(invalid("only a frozen post-write installation can be kept"));
    }
    let published = present(&journal.sibling(&db, "before")?)? && present(&db)?;
    if matches!(journal.phase, Phase::Active | Phase::Frozen)
        && (!published || journal.activated.as_ref() != Some(&identity(&db)?))
    {
        return Err(invalid(
            "active database replaced or a later import intervened; reconcile in reverse order",
        ));
    }
    journal.check_originals()?;
    let locked;
    if published {
        locked = show_snapshot::Exclusive::acquire(&db)?;
        let snapshot = import_snapshot::inspect(&db, false, &plan.dir, None, |from, to| {
            locked.copy_to(from, to)
        })?;
        let inventory = trk_core::import_plan::Inventory::inspect(&snapshot.conn)?;
        if !snapshot.blockers.is_empty() || !inventory.blockers.is_empty() {
            return Err(
                invalid("restore requires an intact, quiescent installation")
                    .with_detail("blockers", json!(inventory.blockers)),
            );
        }
        maintenance(plan)?;
        let backup = plan.dir.join("post-write.sqlite");
        if keep {
            if journal.frozen.as_ref() != Some(&snapshot.fingerprint) || !backup.is_file() {
                return Err(invalid(
                    "frozen database changed or backup missing; reconcile manually",
                ));
            }
            journal.phase = Phase::Kept;
            return finish(plan, &journal, "kept");
        }
        if snapshot.fingerprint != journal.fingerprint || journal.phase == Phase::Frozen {
            if journal.phase != Phase::Frozen {
                let tmp = tempfile::NamedTempFile::new_in(&plan.dir)?;
                snapshot
                    .conn
                    .backup("main", tmp.path(), rusqlite::backup::NO_PROGRESS)?;
                tmp.as_file().sync_all()?;
                tmp.persist(&backup).map_err(|e| e.error)?;
                sync_parent(&backup)?;
                journal.frozen = Some(snapshot.fingerprint);
                journal.activated = Some(identity(&db)?);
                journal.phase = Phase::Frozen;
                journal.save(plan)?;
            }
            return Err(invalid("new writes detected; installation frozen, no originals restored")
                .with_detail("backup",json!(backup)).with_hint("reconcile the post-write delta; `trk import keep PLAN` retains the current installation and abandons automatic rollback"));
        }
        journal.phase = Phase::Restoring;
        journal.save(plan)?;
        // Remove the new database last: on restart its absence means none of
        // its companions can be mistaken for the old installation's WAL.
        for path in COMPANIONS.iter().map(|s| plan.home.join(s)).chain([db]) {
            if present(&path)? {
                move_local(&path, &journal.sibling(&path, "after")?)?;
            }
        }
    } else {
        maintenance(plan)?;
        journal.phase = Phase::Restoring;
        journal.save(plan)?;
    }
    journal.restore()?;
    journal.phase = Phase::Restored;
    finish(plan, &journal, "rolled_back")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_every_prefix_of_retirement_including_split_sqlite_families() {
        for stop in 0..=7 {
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path().canonicalize().unwrap();
            let home = root.join("home");
            let project = root.join("source");
            let dir = root.join("review");
            for path in [&project, &home, &dir] {
                fs::create_dir(path).unwrap();
            }
            let plan = Plan {
                id: super::super::digest(&json!("review")).unwrap(),
                data: Value::Null,
                home,
                dir,
            };
            let mut j = Journal {
                plan: plan.id.clone(),
                phase: Phase::Prepared,
                originals: vec![],
                fingerprint: String::new(),
                activated: None,
                frozen: None,
            };
            let capture = super::super::Capture::default();
            let config = project.join("config.toml");
            let converted = plan.dir.join("converted");
            fs::write(&converted, "new").unwrap();
            for path in [&project, &plan.home] {
                for name in [DB_NAME, "trk.db-shm", "trk.db-wal"] {
                    fs::write(path.join(name), format!("{}:{name}", path.display())).unwrap();
                }
                j.database(&path.join(DB_NAME), &capture).unwrap();
                if path == &project {
                    fs::write(&config, "old").unwrap();
                    j.add(
                        config.clone(),
                        Some(("converted".into(), archive::hash(&converted).unwrap())),
                        &capture,
                    )
                    .unwrap();
                }
            }
            j.save(&plan).unwrap();
            maintenance(&plan).unwrap();
            for original in j.originals.iter().take(stop) {
                move_local(
                    &original.path,
                    &j.sibling(&original.path, "before").unwrap(),
                )
                .unwrap();
                if original.path == config {
                    fs::write(&config, "new").unwrap();
                }
            }
            recover(&plan, false).unwrap();
            assert!(!plan.home.join(MARKER).exists());
            for original in &j.originals {
                assert_eq!(identity(&original.path).unwrap(), original.identity);
                assert_eq!(archive::hash(&original.path).unwrap(), original.sha256);
            }
        }
    }
}
