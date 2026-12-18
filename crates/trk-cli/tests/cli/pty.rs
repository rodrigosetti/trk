use std::fs::File;

/// Both descriptors must be close-on-exec at creation: parallel tests can spawn
/// detached children between openpty and a subsequent fcntl, retaining a slave
/// forever and preventing another test's terminal reader from reaching EOF.
pub(super) fn pair() -> (File, File) {
    use rustix::fs::{Mode, OFlags, open};
    use rustix::pty::{grantpt, ptsname, unlockpt};

    let flags = OFlags::RDWR | OFlags::NOCTTY | OFlags::CLOEXEC;
    let master = open(c"/dev/ptmx", flags, Mode::empty()).unwrap();
    grantpt(&master).unwrap();
    unlockpt(&master).unwrap();
    let name = ptsname(&master, Vec::new()).unwrap();
    let slave = open(&name, flags, Mode::empty()).unwrap();
    (master.into(), slave.into())
}

pub(super) fn nonblocking(master: &File) {
    use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};
    let flags = fcntl_getfl(master).unwrap();
    fcntl_setfl(master, flags | OFlags::NONBLOCK).unwrap();
}

/// spawn returning does not synchronize with observable PTY teardown. In
/// particular, Darwin may briefly return `WouldBlock` after the last slave closes.
/// Only EOF/EIO proves closure; a retained slave must exhaust the deadline.
fn wait_for_eof(master: &mut File, timeout: std::time::Duration) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind, Read};
    use std::time::{Duration, Instant};

    nonblocking(master);
    let deadline = Instant::now() + timeout;
    loop {
        match master.read(&mut [0]) {
            Ok(0) => return Ok(()),
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::IO.raw_os_error()) => {
                return Ok(());
            }
            Err(error)
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
            Err(error) => return Err(error),
            Ok(_) => return Err(Error::new(ErrorKind::InvalidData, "unexpected PTY data")),
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::new(ErrorKind::TimedOut, "PTY slave remains open"));
        }
        std::thread::sleep(remaining.min(Duration::from_millis(1)));
    }
}

struct Reader(std::process::Child);

impl Reader {
    fn spawn(stdin: std::process::Stdio, fork: bool) -> Self {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let mut command = Command::new("/bin/cat");
        command
            .stdin(stdin)
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if fork {
            #[allow(
                unsafe_code,
                reason = "Only pre_exec forces the fork path for the descriptor inheritance test"
            )]
            // SAFETY: the empty hook forces the fork path without performing
            // any operations in the child before exec.
            unsafe {
                command.pre_exec(|| Ok(()))
            };
        }
        Self(command.spawn().unwrap())
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn unrelated_children_cannot_keep_a_terminal_reader_open() {
    use std::process::Stdio;
    use std::time::Duration;

    for fork in [false, true] {
        let (mut master, slave) = pair();
        let mut child = Reader::spawn(Stdio::piped(), fork);
        assert!(child.0.try_wait().unwrap().is_none());
        drop(slave);
        let result = wait_for_eof(&mut master, Duration::from_secs(2));
        assert!(
            result.is_ok(),
            "unrelated child retained the terminal slave (fork={fork}): {result:?}"
        );
        assert!(child.0.try_wait().unwrap().is_none());
    }
}

#[test]
fn inherited_terminal_slave_prevents_eof_until_child_exits() {
    use std::io::ErrorKind;
    use std::process::Stdio;
    use std::time::Duration;

    for fork in [false, true] {
        let (mut master, slave) = pair();
        // Deliberately inherit a slave through stdin without clearing CLOEXEC
        // in the parent, which could leak it into concurrently spawned children.
        let mut child = Reader::spawn(Stdio::from(slave), fork);
        let result = wait_for_eof(&mut master, Duration::from_millis(100));
        assert_eq!(
            result.unwrap_err().kind(),
            ErrorKind::TimedOut,
            "inherited slave was not detected (fork={fork})"
        );
        assert!(child.0.try_wait().unwrap().is_none());
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        wait_for_eof(&mut master, Duration::from_secs(2)).unwrap();
    }
}

#[test]
fn terminal_reader_waits_for_delayed_slave_close() {
    use std::time::Duration;

    let (mut master, slave) = pair();
    // This first wait deterministically encounters WouldBlock and expires.
    assert_eq!(
        wait_for_eof(&mut master, Duration::ZERO)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::TimedOut
    );
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            drop(slave);
        });
        wait_for_eof(&mut master, Duration::from_secs(2)).unwrap();
    });
}
