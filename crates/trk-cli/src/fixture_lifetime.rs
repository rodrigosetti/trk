//! Opt-in lifetime for disposable integration-test homes. Detached CLI
//! processes cannot inherit the test runner's cleanup stack. File locks also
//! release when the runner is killed, without PID probes or a signal handler.
use std::fs::{File, TryLockError};
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

struct Lifetime {
    owner: File,
    _participant: File,
}

static LIFETIME: OnceLock<Lifetime> = OnceLock::new();

pub(crate) fn join() -> io::Result<()> {
    let Some(root) = std::env::var_os("_TRK_TEST_LIFETIME").map(PathBuf::from) else {
        return Ok(());
    };
    let owner = File::open(root.join("fixture-owner"))?;
    let participant = File::open(root.join("fixture-processes"))?;
    participant.lock_shared()?;
    // Join before reading the owner lock. Once teardown starts, a late
    // participant can acquire the barrier but cannot enter CLI dispatch.
    if !owner_alive(&owner)? {
        return Err(io::Error::other("CLI integration fixture has ended"));
    }
    let _ = LIFETIME.set(Lifetime {
        owner,
        _participant: participant,
    });
    Ok(())
}

fn owner_alive(owner: &File) -> io::Result<bool> {
    match owner.try_lock_shared() {
        Err(TryLockError::WouldBlock) => Ok(true),
        Err(TryLockError::Error(err)) => Err(err),
        // A released fixture never restarts; keep the shared lock.
        Ok(()) => Ok(false),
    }
}

pub(crate) fn ended() -> bool {
    LIFETIME
        .get()
        .is_some_and(|lifetime| !owner_alive(&lifetime.owner).unwrap_or(false))
}

pub(crate) async fn until_ended() {
    if LIFETIME.get().is_none() {
        std::future::pending::<()>().await;
    }
    while !ended() {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
}
