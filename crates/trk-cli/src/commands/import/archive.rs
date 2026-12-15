//! A private, non-discoverable archive. Never turn an archived tracker into a
//! second home or recreate a symlink pointing back into an operating checkout.
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use trk_core::Result;

use super::{invalid, save};

#[derive(Serialize)]
pub(super) struct Entry {
    mode: u32,
    sha256: Option<String>,
    symlink: Option<PathBuf>,
}

pub(super) type Files = BTreeMap<PathBuf, Entry>;

pub(super) fn hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 65536];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        digest.update(&buffer[..n]);
    }
    Ok(data_encoding::HEXLOWER.encode(&digest.finalize()))
}

fn collect(
    files: &mut Files,
    path: &Path,
    tracker: bool,
    blockers: &mut Vec<String>,
) -> Result<()> {
    if files.contains_key(path) {
        return Ok(());
    }
    let meta = path.symlink_metadata()?;
    let mut entry = Entry {
        mode: meta.mode(),
        sha256: None,
        symlink: None,
    };
    if meta.is_dir() {
        for child in fs::read_dir(path)? {
            let child = child?;
            if tracker
                && matches!(
                    child.file_name().to_str(),
                    Some("trk.db" | "trk.db-wal" | "trk.db-shm" | "trk.db-journal")
                )
            {
                let meta = child.path().symlink_metadata()?;
                if !meta.is_file() || meta.nlink() != 1 {
                    blockers.push(format!(
                        "linked database or companion: {}",
                        child.path().display()
                    ));
                }
                continue;
            }
            collect(files, &child.path(), false, blockers)?;
        }
    } else if meta.is_symlink() {
        entry.symlink = Some(fs::read_link(path)?);
    } else if meta.is_file() {
        entry.sha256 = Some(hash(path)?);
    } else {
        blockers.push(format!(
            "cannot archive special file {}; stop its owner before replanning",
            path.display()
        ));
    }
    files.insert(path.to_owned(), entry);
    Ok(())
}

pub(super) fn inventory(
    destination: &Value,
    sources: &[Value],
    binaries: &[PathBuf],
    blockers: &mut Vec<String>,
) -> Result<Files> {
    let mut files = Files::new();
    for input in std::iter::once(destination).chain(sources) {
        let db = Path::new(input["database"].as_str().unwrap());
        let parent = db.parent().unwrap();
        // For a detached trk.db the containing directory is NOT a tracker.
        if input["home"].is_string() || parent.ends_with(super::DIR_NAME) {
            collect(&mut files, parent, true, blockers)?;
        } else if db.metadata()?.nlink() != 1 {
            blockers.push(format!("linked detached database: {}", db.display()));
        }
        if let Some(resources) = input["configuration"]["files"].as_object() {
            for (path, expected) in resources {
                let path = Path::new(path).canonicalize()?;
                collect(&mut files, &path, false, blockers)?;
                if files[&path].sha256.as_deref() != expected.as_str() {
                    blockers.push(format!(
                        "configuration changed during inspection: {}",
                        path.display()
                    ));
                }
            }
        }
    }
    for path in binaries
        .iter()
        .chain([&std::env::current_exe()?.canonicalize()?])
    {
        let meta = path.metadata()?;
        if !meta.is_file() || meta.mode() & 0o111 == 0 {
            return Err(invalid(format!(
                "expected an executable file: {}",
                path.display()
            )));
        }
        collect(&mut files, path, false, blockers)?;
    }
    Ok(files)
}

pub(super) fn review_file(
    files: &mut Files,
    path: &Path,
    input: &Value,
    blockers: &mut Vec<String>,
) -> Result<()> {
    collect(files, path, false, blockers)?;
    if files[path]
        .sha256
        .as_ref()
        .map(|hash| format!("sha256:{hash}"))
        .as_deref()
        != input["sha256"].as_str()
    {
        blockers.push(format!(
            "publication review changed during inspection: {}",
            path.display()
        ));
    }
    Ok(())
}

pub(super) fn write(dir: &Path, files: &Files) -> Result<()> {
    let blobs = dir.join("blobs");
    fs::create_dir(&blobs)?;
    for (path, entry) in files {
        let Some(hash) = &entry.sha256 else { continue };
        let target = blobs.join(hash);
        if !target.try_exists()? {
            fs::copy(path, &target)?;
            File::open(target)?.sync_all()?;
        }
    }
    File::open(blobs)?.sync_all()?;
    save(&dir.join("files.json"), &serde_json::to_value(files)?)?;
    Ok(())
}

pub(super) fn verify(dir: &Path, files: &Files) -> Result<()> {
    if super::candidate::read(&dir.join("files.json"))? != serde_json::to_value(files)? {
        return Err(invalid(
            "archive inventory differs from the reviewed inputs",
        ));
    }
    for expected in files
        .values()
        .filter_map(|e| e.sha256.as_ref())
        .collect::<std::collections::BTreeSet<_>>()
    {
        let blob = dir.join("blobs").join(expected);
        if !blob.symlink_metadata()?.is_file() || &hash(&blob)? != expected {
            return Err(invalid(format!(
                "archive integrity failure: {}",
                blob.display()
            )));
        }
    }
    Ok(())
}
