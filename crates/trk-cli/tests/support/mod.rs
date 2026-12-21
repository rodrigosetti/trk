use std::fs::{File, TryLockError};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Owns both the files and the lifetime of commands dispatched against them.
/// The lease is close-on-exec; a detached child cannot keep its owner alive.
pub(crate) struct FixtureDir {
    dir: Option<tempfile::TempDir>,
    lease_dir: tempfile::TempDir,
    lease: Option<File>,
    participants: File,
}

impl FixtureDir {
    pub(crate) fn new(dir: tempfile::TempDir) -> Self {
        // Keep the lease out of the fixture's filesystem surface: some tests
        // use the entire fixture directory as a Git checkout or install root.
        let lease_dir = tempfile::tempdir_in(dir.path().parent().unwrap()).unwrap();
        let lease = File::create_new(lease_dir.path().join("fixture-owner")).unwrap();
        lease.try_lock().unwrap();
        let participants = File::create_new(lease_dir.path().join("fixture-processes")).unwrap();
        Self {
            dir: Some(dir),
            lease_dir,
            lease: Some(lease),
            participants,
        }
    }

    pub(crate) fn path(&self) -> &Path {
        self.dir.as_ref().unwrap().path()
    }

    pub(crate) fn bind<'a>(&self, command: &'a mut Command) -> &'a mut Command {
        command.env("_TRK_TEST_LIFETIME", self.lease_dir.path())
    }
}

impl Drop for FixtureDir {
    #[allow(clippy::panic, reason = "Fail the test when its fixture cannot drain")]
    fn drop(&mut self) {
        drop(self.lease.take());
        let deadline = Instant::now() + Duration::from_secs(12);
        let error = loop {
            match self.participants.try_lock() {
                Ok(()) => return,
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(error) => break error,
            }
        };
        // Do not unlink a database that a process may still be using. Preserve
        // the directory on a broken teardown, including during unwinding.
        let path = self.dir.take().unwrap().keep();
        let message = format!(
            "fixture processes did not drain at {}: {error}",
            path.display()
        );
        if std::thread::panicking() {
            eprintln!("{message}");
        } else {
            panic!("{message}");
        }
    }
}
