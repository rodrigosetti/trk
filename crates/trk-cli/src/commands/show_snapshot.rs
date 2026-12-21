//! Admit or snapshot a tracker without `SQLite` changing its source sidecars.
//!
//! `SQLite` read-only connections can still create WAL/SHM files. Admission uses
//! guarded read-only modes when possible, and a disposable snapshot otherwise.

use std::fs::{File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags};
use trk_core::Store;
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
    // rustix::fs::fcntl_lock always locks the entire file. The database
    // needs SQLite's exact byte range and process-scoped POSIX locks.
    fn short(value: impl TryInto<libc::c_short>) -> io::Result<libc::c_short> {
        value
            .try_into()
            .map_err(|_| io::Error::new(ErrorKind::InvalidInput, "invalid fcntl lock constant"))
    }
    let lock = libc::flock {
        l_type: short(if exclusive {
            libc::F_WRLCK
        } else {
            libc::F_RDLCK
        })?,
        l_whence: short(libc::SEEK_SET)?,
        l_start: start,
        l_len: len,
        l_pid: 0,
    };
    #[allow(unsafe_code, reason = "rustix does not expose byte-range F_SETLK")]
    // SAFETY: file keeps the descriptor open, and F_SETLK only reads the
    // initialized flock synchronously; it does not retain the pointer.
    let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_SETLK, &raw const lock) };
    if result == -1 {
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

struct SourceGuard {
    database: File,
    shm: Option<File>,
    _exclusive: Option<File>,
}

impl SourceGuard {
    fn acquire(source: &Path, freeze_wal: bool) -> Result<Self> {
        let database = File::open(source)?;
        // Prevent last-connection cleanup, journal-mode changes and rollback writes.
        lock(&database, LOCK_START, LOCK_LEN, false, source)?;
        let shm = match File::open(sidecar(source, "-shm")) {
            Ok(file) => Some(file),
            Err(error) if error.kind() == ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let exclusive;
        if let Some(shm) = &shm {
            if freeze_wal {
                // Copies must freeze writers, checkpoints, recovery and DMS
                // initialization. SQLite readers instead use their own WAL locks.
                lock(shm, 0, 0, false, source)?;
            }
            exclusive = None;
        } else if freeze_wal {
            // No WAL index yet: block SQLite connections before they can create it.
            // F_WRLCK requires a writable descriptor, but never writes file bytes.
            let file = OpenOptions::new().read(true).write(true).open(source)
                .map_err(|error| Error::new(
                    Code::NotPermitted,
                    format!("cannot open {} for snapshot locking: {error}", source.display()),
                ).with_hint("grant read/write access to the database for locking; no target bytes are written"))?;
            lock(&file, LOCK_START, LOCK_LEN, true, source)?;
            exclusive = Some(file);
        } else {
            exclusive = None;
        }
        Ok(Self {
            database,
            shm,
            _exclusive: exclusive,
        })
    }

    fn copy_to(&mut self, source: &Path, destination: &Path) -> Result<()> {
        io::copy(&mut self.database, &mut File::create(destination)?)?;
        for suffix in ["-wal", "-journal"] {
            match File::open(sidecar(source, suffix)) {
                Ok(mut file) => {
                    io::copy(&mut file, &mut File::create(sidecar(destination, suffix))?)?;
                }
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

/// The caller must have no `SQLite` connections to the source: POSIX record locks
/// are process-wide, and closing any descriptor for an inode releases its locks.
/// Locks are nonblocking and released by closing these files after the copy.
/// Only the private destination is ever written, including during WAL recovery.
pub(crate) fn copy(source: &Path, destination: &Path) -> Result<()> {
    let physical = std::fs::canonicalize(source)?;
    let source = physical.as_path();
    SourceGuard::acquire(source, true)?.copy_to(source, destination)
}

/// Copy a running installation's committed view without freezing its WAL.
pub(super) fn backup(source: &Path, destination: &Path) -> Result<()> {
    let mut conn = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // Validate and copy the same committed view. No retry can spin under
    // continuous writes: step(-1) requests the entire backup at once.
    let view = conn.transaction()?;
    Store::validate_upgrade(&view, source)?;
    let mut target = Connection::open(destination)?;
    if !matches!(Backup::new(&view, &mut target)?.step(-1)?, StepResult::Done) {
        return Err(Error::new(
            Code::Busy,
            format!(
                "tracker is busy; cannot read a snapshot of {}",
                source.display()
            ),
        )
        .with_hint("retry after the tracker database becomes readable"));
    }
    view.commit()?;
    Ok(())
}

/// Offline cutover must keep `SQLite` clients out until the last rename is
/// durable. Do not open and close *any* other descriptor for the original
/// database while this guard is held (POSIX locks are process-wide).
pub(super) struct Exclusive(File);

impl Exclusive {
    pub(super) fn acquire(path: &Path) -> Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        lock(&file, LOCK_START, LOCK_LEN, true, path)?;
        Ok(Self(file))
    }

    pub(super) fn copy_to(&self, path: &Path, target: &Path) -> Result<()> {
        io::copy(&mut &self.0, &mut File::create_new(target)?)?;
        for suffix in ["-wal", "-journal"] {
            let companion = sidecar(path, suffix);
            if companion.try_exists()? {
                std::fs::copy(companion, sidecar(target, suffix))?;
            }
        }
        Ok(())
    }
}

fn read_only_uri(source: &Path, parameter: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let bytes = source.as_os_str().as_encoded_bytes();
    let mut uri = String::with_capacity(bytes.len() + parameter.len() + 6);
    uri.push_str("file:");
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push('%');
            uri.push(char::from(HEX[usize::from(byte >> 4)]));
            uri.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    uri.push('?');
    uri.push_str(parameter);
    uri
}

fn admission_guard(
    source: &Path,
    freeze_wal: bool,
    deadline: Instant,
) -> Result<Option<SourceGuard>> {
    match SourceGuard::acquire(source, freeze_wal) {
        Ok(guard) => Ok(Some(guard)),
        Err(error) if error.code() == Code::Busy => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(error);
            }
            // acquire has dropped every partial lock. The next attempt must
            // observe sidecars again: another opener may have initialized WAL.
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Run before opening any source `SQLite` connections, including read-only ones.
/// Existing writable connections in this process can bypass `readonly_shm` by
/// sharing their WAL index; closing probe descriptors also releases their locks.
pub(crate) fn check_upgrade(source: &Path) -> Result<()> {
    inspect(source, |_| Ok(()))
}

/// Read admission-time decisions from the same validated, sidecar-safe view.
pub(crate) fn inspect<T>(source: &Path, read: impl Fn(&Connection) -> Result<T>) -> Result<T> {
    let physical = std::fs::canonicalize(source)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        // Even read-only SQLite opens can adjust WAL/SHM ownership when run as root.
        if !rustix::process::geteuid().is_root() {
            {
                let Some(guard) = admission_guard(&physical, false, deadline)? else {
                    continue;
                };
                let wal = sidecar(&physical, "-wal").try_exists()?;
                let journal = sidecar(&physical, "-journal").try_exists()?;
                let parameter = match (wal, guard.shm.is_some(), journal) {
                    // Recheck absence while the shared database lock prevents cleanup.
                    (false, false, false) => Some("immutable=1"),
                    // The database lock prevents cleanup between this check and open.
                    // readonly_shm alone would still create a missing WAL.
                    (true, true, false) => Some("readonly_shm=1"),
                    _ => None,
                };
                if let Some(parameter) = parameter {
                    let conn = Connection::open_with_flags(
                        read_only_uri(&physical, parameter),
                        OpenFlags::SQLITE_OPEN_READ_ONLY
                            | OpenFlags::SQLITE_OPEN_URI
                            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
                    )?;
                    conn.busy_timeout(deadline.saturating_duration_since(Instant::now()))?;
                    let result = Store::validate_upgrade(&conn, source).and_then(|()| read(&conn));
                    let changed = parameter == "immutable=1"
                        && (sidecar(&physical, "-wal").try_exists()?
                            || sidecar(&physical, "-shm").try_exists()?
                            || sidecar(&physical, "-journal").try_exists()?);
                    if !changed {
                        match &result {
                            // A read-only WAL index may require recovery or lack a usable
                            // read mark. Only the disposable copy may perform recovery.
                            Err(Error::Sqlite(rusqlite::Error::SqliteFailure(error, _)))
                                if matches!(
                                    error.code,
                                    rusqlite::ErrorCode::ReadOnly | rusqlite::ErrorCode::CannotOpen
                                ) => {}
                            _ => return result,
                        }
                    }
                }
                // Drop SQLite before the guard, and both before reacquiring locks:
                // closing SQLite descriptors can release this process's record locks.
            }
        }
        let Some(mut guard) = admission_guard(&physical, true, deadline)? else {
            continue;
        };
        let snapshot = tempfile::tempdir()?;
        let database = snapshot.path().join(crate::env::DB_NAME);
        guard.copy_to(&physical, &database)?;
        drop(guard);
        let conn = Connection::open(&database)?;
        Store::validate_upgrade(&conn, source)?;
        return read(&conn);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use trk_core::StoreOpts;

    #[test]
    fn online_backup_reports_busy_when_no_read_view_is_available() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.db");
        let destination = dir.path().join("snapshot.db");
        drop(Store::install(&source, StoreOpts::default()).unwrap());
        let writer = Connection::open(&source).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = DELETE; BEGIN EXCLUSIVE;")
            .unwrap();

        let start = Instant::now();
        let error = backup(&source, &destination).unwrap_err();
        assert_eq!(error.code(), Code::Busy, "{error}");
        assert!(start.elapsed() < Duration::from_secs(10));
        assert!(!destination.exists());
        writer.execute_batch("ROLLBACK").unwrap();
        backup(&source, &destination).unwrap();
    }
}
