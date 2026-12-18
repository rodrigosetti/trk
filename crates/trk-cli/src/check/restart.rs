//! Re-exec at queue boundaries, carrying only the current pass's results.

use std::fs::File;
use std::io::{Seek, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use super::CheckView;
use trk_core::error::Result;

use crate::env::Env;

const HANDOFF: &str = "_TRK_CHECK_RESTART";

/// Consume one anonymous queue or terminal handoff at single-threaded startup.
/// Call only for a matching exec PID. Startup opens its own files close-on-exec.
pub(crate) fn inherited_file(fd: i32) -> std::io::Result<File> {
    // A raw number from the environment is not yet safe to borrow as an AsFd.
    #[allow(
        unsafe_code,
        reason = "probe an untrusted descriptor before claiming ownership"
    )]
    // SAFETY: F_GETFD takes only the raw integer; an invalid fd returns EBADF.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    if flags == -1 {
        return Err(std::io::Error::last_os_error());
    }
    if fd < 3 || flags & libc::FD_CLOEXEC != 0 {
        return Err(std::io::Error::other("not an inherited handoff descriptor"));
    }
    #[allow(
        unsafe_code,
        reason = "exec transfers ownership without creating a Rust handle"
    )]
    // SAFETY: the descriptor is open, non-stdio and inherited across exec.
    // No Rust owner survived exec and no other thread can close or reuse it
    // between the probe and adoption. The reader consumes and closes it once.
    let file = unsafe { File::from_raw_fd(fd) };
    Ok(file)
}

/// Called first in main, before any threads or environment readers exist.
/// The private handoff variable is restored to its original (possibly non-UTF8)
/// value before parsing arguments or spawning subprocesses.
pub(crate) fn resume() -> std::io::Result<Vec<CheckView>> {
    let Some(value) = std::env::var_os(HANDOFF) else {
        return Ok(vec![]);
    };
    let Some((pid, fd)) = value.to_str().and_then(|s| s.split_once(':')) else {
        return Ok(vec![]);
    };
    if pid.parse::<u32>().ok() != Some(std::process::id()) {
        return Ok(vec![]);
    }
    let fd = fd
        .parse::<i32>()
        .ok()
        .filter(|fd| *fd >= 3)
        .ok_or_else(|| std::io::Error::other("invalid queue restart descriptor"))?;
    let file = inherited_file(fd)?;
    let (original, results): (Option<Vec<u8>>, Vec<CheckView>) = serde_json::from_reader(file)?;
    if let Some(value) = original {
        if value.contains(&0) {
            return Err(std::io::Error::other("invalid queue restart environment"));
        }
        #[allow(
            unsafe_code,
            reason = "restore the caller's private variable after exec"
        )]
        // SAFETY: main calls resume before spawning threads or environment readers.
        unsafe {
            std::env::set_var(HANDOFF, std::ffi::OsString::from_vec(value));
        };
    } else {
        #[allow(unsafe_code, reason = "remove the consumed private exec marker")]
        // SAFETY: main calls resume before spawning threads or environment readers.
        unsafe {
            std::env::remove_var(HANDOFF);
        };
    }
    Ok(results)
}

pub(super) struct Executable {
    path: PathBuf,
    // Keep the original inode alive so an installer cannot recycle its identity.
    _original: File,
    identity: (u64, u64, u64, i64, i64, i64, i64),
}

impl Executable {
    pub(super) fn new() -> std::io::Result<Self> {
        let path = std::env::current_exe()?;
        let original = File::open(&path)?;
        let identity = Self::identity(&original.metadata()?);
        Ok(Self {
            path,
            _original: original,
            identity,
        })
    }

    fn identity(m: &std::fs::Metadata) -> (u64, u64, u64, i64, i64, i64, i64) {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }

    pub(super) fn changed(&self) -> std::io::Result<bool> {
        let current = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            // An installer may temporarily remove the path before renaming.
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        Ok(Self::identity(&current) != self.identity)
    }

    pub(super) fn restart(&self, env: &Env, results: &[CheckView], managed: bool) -> Result<()> {
        // Never abandon durable ownership if a pass's cleanup/release failed.
        if env
            .store()?
            .read(None, |c: &trk_core::Ctx<'_>| c.check_lock())?
            .is_some_and(|(pid, _, _, _)| pid == i64::from(std::process::id()))
        {
            return Err(std::io::Error::other("cannot restart while owning the queue lock").into());
        }
        // Anonymous storage avoids argv/environment size limits and stale files.
        // Only this one descriptor survives exec; the new main consumes it.
        let mut file = tempfile::tempfile()?;
        serde_json::to_writer(
            &mut file,
            &(
                std::env::var_os(HANDOFF).map(|s| s.as_bytes().to_vec()),
                results,
            ),
        )?;
        file.rewind()?;
        let fd = file.as_raw_fd();
        // Only this anonymous file crosses exec, after gate subprocesses have stopped.
        rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty())
            .map_err(std::io::Error::from)?;
        std::io::stdout().flush()?;
        eprintln!(
            "trk queue: executable updated; restarting with {}",
            self.path.display()
        );
        std::io::stderr().flush()?;
        let mut args = std::env::args_os();
        let mut command = Command::new(&self.path);
        if let Some(arg0) = args.next() {
            command.arg0(arg0);
        }
        if managed {
            command.env(
                super::lifecycle::MANAGED_PID,
                std::process::id().to_string(),
            );
        }
        let error = command
            .args(args)
            .env("TRK_HOME", &env.loc.home.dir)
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env(HANDOFF, format!("{}:{fd}", std::process::id()))
            .exec();
        Err(error.into())
    }
}
