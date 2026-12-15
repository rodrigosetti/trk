use std::fs::{self, File};
use std::path::{Path, PathBuf};

use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::Result;
use trk_core::repository::Checkout;

use super::publication_review::Entries;

// Never descend through symlinks, arbitrary user directories or worktrees.
pub(super) fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.symlink_metadata()?.is_dir() {
        return Ok(Vec::new());
    }
    let mut paths = fs::read_dir(dir)?
        .map(|e| e.map(|entry| entry.path()))
        .collect::<std::io::Result<Vec<_>>>()?;
    paths.sort();
    Ok(paths)
}

pub(super) fn inventory(
    dir: &Path,
    db: &Connection,
    checkout: Option<&Checkout>,
    reviews: &mut Entries,
    blockers: &mut Vec<String>,
) -> Result<Value> {
    let mut runtime = Vec::new();
    let mut unrecognized = Vec::new();
    let mut evidence = Vec::new();
    for path in children(dir)? {
        let name = path.file_name().unwrap().to_string_lossy();
        match name.as_ref() {
            "trk.db" | "trk.db-wal" | "trk.db-shm" | "trk.db-journal" | "config.toml"
            | "home-version" => continue,
            "worktrees" | "sessions" => {
                runtime.push(json!({"path":path,"entries":children(&path)?,"action":"archive separately; do not grant session authority"}));
            }
            "checks" => {
                if !path.symlink_metadata()?.is_dir() {
                    blockers.push(format!(
                        "cannot inspect publication evidence {}",
                        path.display()
                    ));
                    continue;
                }
                for child in children(&path)? {
                    if !child.ends_with("operations") {
                        unrecognized.push(child);
                        continue;
                    }
                    if !child.symlink_metadata()?.is_dir() {
                        blockers.push(format!(
                            "cannot inspect operation directory {}",
                            child.display()
                        ));
                        continue;
                    }
                    for operation in children(&child)? {
                        evidence.push(publication(
                            &operation, db, dir, checkout, reviews, blockers,
                        )?);
                    }
                }
            }
            "queue-control.lock"
            | "queue-supervisor.lock"
            | "worker-dispatch.lock"
            | "worker-retirement.lock" => {
                if !path.symlink_metadata()?.is_file()
                    || File::open(&path)?.try_lock_shared().is_err()
                {
                    blockers.push(format!(
                        "runtime lock held or unavailable: {}",
                        path.display()
                    ));
                }
                runtime.push(json!({"path":path,"action":"exclude lock"}));
            }
            "backups" | "queue.log" | "install-source.json" => {
                runtime.push(json!({"path":path,"action":"retain in archive"}))
            }
            _ => {
                if name.contains("journal") || name.contains("recovery") || name.ends_with(".lock")
                {
                    blockers.push(format!(
                        "review possible recovery state: {}",
                        path.display()
                    ));
                }
                unrecognized.push(path);
            }
        }
    }
    Ok(json!({"runtime":runtime,"evidence":evidence,"unrecognized":unrecognized}))
}

fn publication(
    dir: &Path,
    db: &Connection,
    tracker: &Path,
    checkout: Option<&Checkout>,
    reviews: &mut Entries,
    blockers: &mut Vec<String>,
) -> Result<Value> {
    let path = dir.join("operation.json");
    let wait = dir.file_name().unwrap().to_string_lossy();
    let bytes =
        if dir.symlink_metadata()?.is_dir() && path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            Some(fs::read(&path)?)
        } else {
            None
        };
    let journal: Value = bytes
        .as_deref()
        .and_then(|bytes| serde_json::from_slice(bytes).ok())
        .unwrap_or_default();
    let stage = journal["stage"].as_str().unwrap_or("unknown");
    let acknowledged = match (stage,journal["operation_id"].as_str()) {
        ("published",Some(id)) if journal["verification_result"] == 0 && journal["verified_oid"].is_string() && journal["published_oid"] == journal["verified_oid"] => {
            db.query_row("SELECT EXISTS(SELECT 1 FROM gate_result WHERE wait_id=?1 AND json_extract(snapshot,'$.evidence.observation.receipt.evidence.operation_id.value')=?2 AND json_extract(snapshot,'$.evidence.observation.receipt.evidence.published_oid.value')=?3)", rusqlite::params![wait,id,journal["published_oid"].as_str()], |r|r.get(0))?
        }
        ("failed",Some(_)) => db.query_row("SELECT EXISTS(SELECT 1 FROM gate_result WHERE wait_id=?1 AND json_extract(snapshot,'$.evidence.observation.outcome')='needs_attention')",[wait.as_ref()],|r|r.get(0))?,
        _ => false,
    };
    let mut review = Value::Null;
    if !acknowledged {
        let mut admitted = false;
        if let Some(entry) = reviews.remove(wait.as_ref()) {
            match entry.inspect(db, tracker, checkout) {
                Ok((accepted, evidence)) => {
                    admitted = accepted;
                    review = evidence;
                    if !accepted {
                        blockers.push(format!(
                            "publication evidence is unapproved or changed: {}",
                            dir.display()
                        ));
                    }
                }
                Err(error) => blockers.push(format!(
                    "invalid publication review for {}: {error}",
                    dir.display()
                )),
            }
        }
        if !admitted {
            if bytes.is_none() {
                blockers.push(format!(
                    "missing publication journal or unresolved operation: {}",
                    dir.display()
                ));
            } else {
                blockers.push(format!(
                    "publication recovery required ({stage}): {}",
                    path.display()
                ));
            }
        }
    }
    let mut evidence = match bytes {
        Some(bytes) => {
            json!({"path":path,"stage":stage,"acknowledged":acknowledged,"sha256":data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))})
        }
        None => json!({"path":dir,"stage":"unknown"}),
    };
    if !review.is_null() {
        evidence["terminal_review"] = review;
    }
    Ok(evidence)
}
