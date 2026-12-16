//! The directory lock belongs to the listener, never to a PID file. Clients
//! serialize demand launch separately so a dying starter cannot strand a lock.
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{Error, ErrorKind, Result};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use super::Mode;

fn owned(meta: &fs::Metadata) -> bool {
    // SAFETY: geteuid takes no arguments and always succeeds.
    meta.uid() == unsafe { libc::geteuid() }
}

pub(super) fn directory(home: &Path, mode: Mode, create: bool) -> Result<PathBuf> {
    let parent = fs::metadata(home)?;
    if !owned(&parent) || parent.mode() & 0o022 != 0 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "TRK_HOME must be owned by this user and not writable by others",
        ));
    }
    let dir = home.join(mode.directory());
    if create {
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            result => result?,
        }
    }
    let meta = fs::symlink_metadata(&dir)?;
    if !meta.is_dir() || !owned(&meta) || meta.mode() & 0o777 != 0o700 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "server directory must be private (0700) and owned by this user",
        ));
    }
    Ok(dir)
}

pub(super) fn private_file(path: &Path, append: bool) -> Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .append(append)
        .create(append)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !owned(&meta) || meta.nlink() != 1 || meta.mode() & 0o777 != 0o600 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "expected a private server file (0600)",
        ));
    }
    Ok(file)
}

// Only during single-threaded CLI startup. Even an ordinary absolute TRK_HOME
// can exceed Darwin's sun_path limit. Restore cwd on every error path.
fn relative<T>(dir: &Path, f: impl FnOnce(&Path) -> Result<T>) -> Result<T> {
    let cwd = std::env::current_dir()?;
    std::env::set_current_dir(dir)?;
    let result = f(Path::new("api.sock"));
    std::env::set_current_dir(cwd)?;
    result
}

pub(super) fn locked(dir: &Path) -> Result<bool> {
    match File::open(dir)?.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(e)) => Err(e),
    }
}

fn check_socket(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || !owned(&meta) || meta.mode() & 0o600 != 0o600 {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "refusing to use an inaccessible or unexpected server socket",
        ));
    }
    Ok(())
}

pub(super) fn connect(dir: &Path) -> Result<UnixStream> {
    relative(dir, |path| {
        check_socket(path)?;
        UnixStream::connect(path)
    })
}

pub(super) struct Socket {
    pub path: PathBuf,
    inode: u64,
    _lock: File,
}

impl Socket {
    pub fn bind(home: &Path, mode: Mode) -> Result<(Self, UnixListener)> {
        let dir = directory(home, mode, true)?;
        let lock = File::open(&dir)?;
        lock.try_lock().map_err(|e| match e {
            TryLockError::WouldBlock => Error::new(
                ErrorKind::AddrInUse,
                "trk server already running for this home",
            ),
            TryLockError::Error(e) => e,
        })?;
        let listener = relative(&dir, |path| {
            match check_socket(path) {
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(e),
                Ok(()) => match UnixStream::connect(path) {
                    Err(e) if e.kind() == ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                    Err(e) => return Err(e),
                    Ok(_) => {
                        return Err(Error::new(
                            ErrorKind::AddrInUse,
                            "server socket already in use",
                        ));
                    }
                },
            }
            UnixListener::bind(path)
        })?;
        let path = dir.join("api.sock");
        let inode = fs::symlink_metadata(&path)?.ino();
        let guard = Self {
            path,
            inode,
            _lock: lock,
        };
        fs::set_permissions(&guard.path, Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok((guard, listener))
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|meta| meta.ino() == self.inode && meta.file_type().is_socket())
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
