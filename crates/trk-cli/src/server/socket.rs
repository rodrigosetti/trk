//! Serialize discovery and stale recovery on the private directory itself.

use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{ErrorKind, Result};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

use super::Mode;

pub(super) struct Socket {
    pub path: PathBuf,
    inode: u64,
    _lock: File,
}

impl Socket {
    /// Called during single-threaded startup. Bind relative to the directory:
    /// even an ordinary absolute TRK_HOME can exceed Darwin's sun_path limit.
    pub fn bind(home: &Path, mode: Mode) -> Result<(Self, UnixListener)> {
        // SAFETY: geteuid takes no arguments and always succeeds.
        let uid = unsafe { libc::geteuid() };
        let parent = fs::metadata(home)?;
        if parent.uid() != uid || parent.mode() & 0o022 != 0 {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "TRK_HOME must be owned by this user and not writable by others",
            ));
        }
        let dir = home.join(mode.directory());
        match DirBuilder::new().mode(0o700).create(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            result => result?,
        }
        let meta = fs::symlink_metadata(&dir)?;
        if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o777 != 0o700 {
            return Err(std::io::Error::new(
                ErrorKind::PermissionDenied,
                "server directory must be private (0700) and owned by this user",
            ));
        }
        let lock = File::open(&dir)?;
        lock.try_lock().map_err(|e| match e {
            std::fs::TryLockError::WouldBlock => std::io::Error::new(
                ErrorKind::AddrInUse,
                "trk server already running for this home",
            ),
            std::fs::TryLockError::Error(e) => e,
        })?;
        let cwd = std::env::current_dir()?;
        std::env::set_current_dir(&dir)?;
        let result = bind_local(Path::new("api.sock"), uid);
        std::env::set_current_dir(cwd)?;
        let listener = result?;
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

    /// Only after bind validated the private directory and found another owner.
    /// The lock is acquired before listen, so a concurrent start may be mid-bind.
    pub fn connect(home: &Path, mode: Mode) -> Result<UnixStream> {
        use std::time::{Duration, Instant};

        let cwd = std::env::current_dir()?;
        std::env::set_current_dir(home.join(mode.directory()))?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let stream = loop {
            match UnixStream::connect("api.sock") {
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused)
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(Duration::from_millis(25));
                }
                result => break result,
            }
        };
        std::env::set_current_dir(cwd)?;
        stream
    }
}

fn bind_local(path: &Path, uid: u32) -> Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(e),
        Ok(meta) => {
            if !meta.file_type().is_socket() || meta.uid() != uid || meta.mode() & 0o600 != 0o600 {
                return Err(std::io::Error::new(
                    ErrorKind::PermissionDenied,
                    "refusing to replace an inaccessible or unexpected server socket",
                ));
            }
            match UnixStream::connect(path) {
                Err(e) if e.kind() == ErrorKind::ConnectionRefused => fs::remove_file(path)?,
                Err(e) => return Err(e),
                Ok(_) => {
                    return Err(std::io::Error::new(
                        ErrorKind::AddrInUse,
                        "server socket already in use",
                    ));
                }
            }
        }
    }
    UnixListener::bind(path)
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
