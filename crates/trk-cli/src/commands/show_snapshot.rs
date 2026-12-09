//! Snapshot a foreign tracker without SQLite creating or changing its sidecars.
//!
//! This is deliberately separate from Store::open_read_only: SQLite read-only
//! connections can still create WAL/SHM files in the source directory.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use trk_core::error::{Code, Error, Result};

// SQLite's Unix VFS database lock range, including PENDING and RESERVED:
// https://sqlite.org/fileformat2.html#the_lock_byte_page
const LOCK_START: libc::off_t = 0x4000_0000;
const LOCK_LEN: libc::off_t = 512;

fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn lock(
    file: &File,
    start: libc::off_t,
    len: libc::off_t,
    exclusive: bool,
    source: &Path,
) -> Result<()> {
    // SAFETY: all-zero is a valid initial flock; all fields used by F_SETLK
    // are assigned below. The file descriptor and pointer live through fcntl.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = if exclusive {
        libc::F_WRLCK as _
    } else {
        libc::F_RDLCK as _
    };
    lock.l_whence = libc::SEEK_SET as _;
    lock.l_start = start;
    lock.l_len = len;
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &lock) } == -1 {
        let error = io::Error::last_os_error();
        if matches!(error.raw_os_error(), Some(libc::EACCES | libc::EAGAIN)) {
            return Err(Error::new(
                Code::Busy,
                format!("tracker is busy; cannot snapshot {}", source.display()),
            )
            .with_hint("retry after the target's current write or checkpoint finishes"));
        }
        return Err(error.into());
    }
    Ok(())
}

/// Check upgrade admission without SQLite touching the original WAL index.
/// Like `copy`, the caller must hold no SQLite source connections.
pub(crate) fn check_upgrade(source: &Path) -> Result<()> {
    let snapshot = tempfile::tempdir()?;
    let database = snapshot.path().join(crate::env::DB_NAME);
    copy(source, &database)?;
    trk_core::Store::check_upgrade(&database).map_err(|mut error| {
        if let Error::Coded(coded) = &mut error {
            let temporary = database.to_string_lossy();
            let original = source.to_string_lossy();
            coded.message = coded.message.replace(temporary.as_ref(), original.as_ref());
            if let Some(hint) = &mut coded.hint {
                *hint = hint.replace(temporary.as_ref(), original.as_ref());
            }
            if coded.detail.contains_key("database") {
                coded
                    .detail
                    .insert("database".into(), original.as_ref().into());
            }
        }
        error
    })
}

/// The caller must have no SQLite connections to the source: POSIX record locks
/// are process-wide, and closing any descriptor for an inode releases its locks.
/// Locks are nonblocking and released by closing these files after the copy.
/// Only the private destination is ever written, including during WAL recovery.
pub(crate) fn copy(source: &Path, destination: &Path) -> Result<()> {
    let mut database = File::open(source)?;
    // Prevent last-connection cleanup, journal-mode changes and rollback writes.
    lock(&database, LOCK_START, LOCK_LEN, false, source)?;
    let shm = match File::open(sidecar(source, "-shm")) {
        Ok(file) => Some(file),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    let exclusive;
    if let Some(shm) = &shm {
        // Shared locks across the WAL index block writers, checkpoints and
        // recovery, while allowing other readers. A zero length means to EOF,
        // including future growth, and covers SQLite's DMS initialization lock.
        lock(shm, 0, 0, false, source)?;
        exclusive = None;
    } else {
        // No WAL index yet: block SQLite connections before they can create it.
        // F_WRLCK requires a writable descriptor, but never writes file bytes.
        let file = OpenOptions::new().read(true).write(true).open(source)
            .map_err(|error| Error::new(
                Code::NotPermitted,
                format!("cannot open {} for snapshot locking: {error}", source.display()),
            ).with_hint("grant read/write access to the database for locking; no target bytes are written"))?;
        lock(&file, LOCK_START, LOCK_LEN, true, source)?;
        exclusive = Some(file);
    }
    io::copy(&mut database, &mut File::create(destination)?)?;
    for suffix in ["-wal", "-journal"] {
        match File::open(sidecar(source, suffix)) {
            Ok(mut file) => {
                io::copy(&mut file, &mut File::create(sidecar(destination, suffix))?)?;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    // Keep every descriptor alive until both the database and WAL are copied.
    drop(exclusive);
    drop(shm);
    drop(database);
    Ok(())
}
