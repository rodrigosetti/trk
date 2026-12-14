use super::*;
use std::fs::File;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::symlink;
use std::time::{Duration, Instant};

struct Terminal {
    master: File,
    slave: File,
}

impl Terminal {
    fn new() -> Self {
        let (master, slave) = pty::pair();
        // SAFETY: master is live; only its file status flags are changed.
        unsafe {
            assert_eq!(
                libc::fcntl(master.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK),
                0
            );
        }
        Self { master, slave }
    }

    fn run(&mut self, mut command: StdCommand, stdin: bool, stdout: bool) -> (bool, String) {
        command
            .stdin(if stdin {
                Stdio::from(self.slave.try_clone().unwrap())
            } else {
                Stdio::null()
            })
            .stdout(if stdout {
                Stdio::from(self.slave.try_clone().unwrap())
            } else {
                Stdio::piped()
            })
            .stderr(Stdio::piped());
        let mut child = command.spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut terminal_output = Vec::new();
        loop {
            self.read_available(&mut terminal_output);
            if child.try_wait().unwrap().is_some() {
                break;
            }
            if Instant::now() >= deadline {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("install blocked waiting for terminal input");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let output = child.wait_with_output().unwrap();
        let mut text = String::from_utf8(output.stdout).unwrap();
        text.push_str(&String::from_utf8(output.stderr).unwrap());
        self.read_available(&mut terminal_output);
        text.push_str(&String::from_utf8(terminal_output).unwrap());
        (output.status.success(), text)
    }

    fn read_available(&mut self, text: &mut Vec<u8>) {
        loop {
            let mut buffer = [0; 4096];
            match self.master.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => text.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.raw_os_error() == Some(libc::EIO) => break,
                Err(e) => panic!("reading terminal: {e}"),
            }
        }
    }
}

fn isolated() -> Env {
    let e = Env {
        dir: tempfile::tempdir().unwrap(),
    };
    std::fs::create_dir(e.repo()).unwrap();
    let bin = e.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, target) in [("git", "/usr/bin/git"), ("sh", "/bin/sh")] {
        symlink(target, bin.join(name)).unwrap();
    }
    e
}

fn command(e: &Env, args: &[&str]) -> StdCommand {
    let mut command = e.std_cmd();
    command
        .env_remove("TRK_HOME")
        .env("PATH", e.dir.path().join("bin"))
        .args(args);
    command
}

fn snapshot(e: &Env) -> Vec<(PathBuf, Option<Vec<u8>>)> {
    fn visit(path: &Path, entries: &mut Vec<(PathBuf, Option<Vec<u8>>)>) {
        if !path.exists() {
            return;
        }
        if path.is_dir() {
            entries.push((path.to_owned(), None));
            for entry in std::fs::read_dir(path).unwrap() {
                visit(&entry.unwrap().path(), entries);
            }
        } else {
            entries.push((path.to_owned(), Some(std::fs::read(path).unwrap())));
        }
    }
    let mut entries = Vec::new();
    for path in [e.repo(), e.user_dir(), e.dir.path().join("home")] {
        visit(&path, &mut entries);
    }
    entries.sort();
    entries
}

fn assert_no_prompt(text: &str) {
    for prompt in ["Apply setup?", "Setup mode", "Choice [1] (q cancels):"] {
        assert!(!text.contains(prompt), "unexpected guided prompt: {text}");
    }
}

#[test]
fn guided_rejects_machine_formats_without_prompt_or_writes() {
    let cases: &[(&[&str], Option<&str>)] = &[
        (&["--json", "install", "--guided"], None),
        (&["--format", "json", "install", "--guided"], None),
        (&["--format", "jsonl", "install", "--guided"], None),
        (&["install", "--guided"], Some("json")),
        (&["install", "--guided"], Some("jsonl")),
    ];
    for (args, format) in cases {
        let e = isolated();
        let before = snapshot(&e);
        let mut command = command(&e, args);
        if let Some(format) = format {
            command.env("TRK_FORMAT", format);
        }
        let (success, text) = Terminal::new().run(command, true, true);
        assert!(!success, "{args:?}: {text}");
        assert!(text.contains("bad_args"), "{text}");
        assert_no_prompt(&text);
        assert_eq!(snapshot(&e), before);
    }
}

#[test]
fn guided_requires_both_stdin_and_stdout_terminals_without_writes() {
    for (stdin, stdout) in [(false, false), (false, true), (true, false)] {
        let e = isolated();
        let before = snapshot(&e);
        let (success, text) =
            Terminal::new().run(command(&e, &["install", "--guided"]), stdin, stdout);
        assert!(!success, "{text}");
        assert!(text.to_lowercase().contains("terminal"), "{text}");
        assert_no_prompt(&text);
        assert_eq!(snapshot(&e), before);
    }
}

#[test]
fn guided_conflicting_install_modifiers_fail_without_prompt_or_writes() {
    for modifier in [
        vec!["--force"],
        vec!["--bundle", "local"],
        vec!["--from", "."],
        vec!["--minimal"],
        vec!["--list-bundles"],
    ] {
        let e = isolated();
        let before = snapshot(&e);
        let mut args = vec!["install", "--guided"];
        args.extend(modifier);
        let (success, text) = Terminal::new().run(command(&e, &args), true, true);
        assert!(!success, "{args:?}: {text}");
        assert_no_prompt(&text);
        assert_eq!(snapshot(&e), before);
    }
}

#[test]
fn ordinary_install_stays_noninteractive_in_pipes_and_terminals() {
    for (args, terminal) in [
        (vec!["install"], false),
        (vec!["--json", "install"], false),
        (vec!["install"], true),
        (vec!["--json", "install"], true),
    ] {
        let e = isolated();
        let (success, text) = Terminal::new().run(command(&e, &args), terminal, terminal);
        assert!(success, "{args:?}: {text}");
        assert_no_prompt(&text);
        let tracker = e.dir.path().join("home/.trk");
        assert!(tracker.join("config.toml").is_file());
        assert!(tracker.join("trk.db").is_file());
        assert!(!e.trk_dir().exists());
        if args.contains(&"--json") {
            // Parse the complete envelope, not just its first pretty-printed line.
            let envelope = serde_json::Deserializer::from_str(&text)
                .into_iter::<Value>()
                .next()
                .unwrap()
                .unwrap();
            assert_eq!(envelope["ok"], true);
            assert!(envelope["data"].is_object());
        }
    }
}
