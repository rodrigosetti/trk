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

#[test]
fn unrelated_children_cannot_keep_a_terminal_reader_open() {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};

    struct Reader(Child);
    impl Drop for Reader {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    for fork in [false, true] {
        let (mut master, slave) = pair();
        let mut command = Command::new("/bin/cat");
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if fork {
            // SAFETY: the empty hook forces the fork path without performing
            // any operations in the child before exec.
            unsafe { command.pre_exec(|| Ok(())) };
        }
        let mut child = Reader(command.spawn().unwrap());
        assert!(child.0.try_wait().unwrap().is_none());
        drop(slave);
        // SAFETY: master is live and this only changes its file status flags.
        unsafe {
            let flags = libc::fcntl(master.as_raw_fd(), libc::F_GETFL);
            assert!(flags >= 0);
            assert_eq!(
                libc::fcntl(master.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK),
                0
            );
        }
        let result = master.read(&mut [0]);
        assert!(
            matches!(result, Ok(0))
                || matches!(&result, Err(error) if error.raw_os_error() == Some(libc::EIO)),
            "unrelated child retained the terminal slave (fork={fork}): {result:?}"
        );
        assert!(child.0.try_wait().unwrap().is_none());
    }
}
