use super::*;

const CONTROL: &str = "TRK_FIXTURE_LIFETIME_CONTROL";
const HOOK: &str = "fixture_lifetime::interrupted_owner_subprocess";

#[test]
#[ignore = "spawned by interrupted_fixture_drains_detached_processes"]
fn interrupted_owner_subprocess() {
    let control = PathBuf::from(std::env::var_os(CONTROL).unwrap());
    let e = Env::named_in(support::FixtureDir::new(
        tempfile::tempdir_in(&control).unwrap(),
    ));
    let actor = "agent:omp:fixture-harness";
    let issue = e.create(&["fake harness"]);
    e.ok(&["--as", actor, "claim", &issue]);
    e.waiting("TERM-resistant check", STUBBORN_CHECK);
    let server = e.ok(&["server", "start"]);

    let mut watch = e.std_cmd();
    watch
        .args(["queue", "run", "--all", "--watch", "1h", "--no-gc"])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let watcher = CheckRunner::spawn_command(&e, watch);
    let gate = watcher.ready();
    let check_pid = watcher.descendant_ready();
    check_watch::snapshot(&e, watcher.child.id(), true);

    let fake_pid = e.repo().join("fake-harness");
    let mut supervise = e.std_cmd();
    supervise
        .args([
            "session",
            "supervise",
            "--issue",
            &issue,
            "--actor",
            actor,
            "--",
            "python3",
            "-c",
            "import os, pathlib, signal, time\n\
             signal.signal(signal.SIGTERM, signal.SIG_IGN)\n\
             pathlib.Path('fake-harness').write_text(str(os.getpid()))\n\
             while True: time.sleep(0.02)",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let supervisor = CheckRunner::spawn_command(&e, supervise);
    check_wait_until("fake harness readiness", || pid_at(&fake_pid).is_some());

    let evidence = json!({
        "home": e.trk_dir(),
        "origin": server["origin"],
        "pids": [fixture_process::listener(&e.trk_dir()), i64::from(watcher.child.id()),
                 gate, check_pid, i64::from(supervisor.child.id()),
                 pid_at(&fake_pid).unwrap()],
    });
    std::fs::write(control.join("writing"), evidence.to_string()).unwrap();
    std::fs::rename(control.join("writing"), control.join("ready")).unwrap();
    // The outer test kills this runner without executing any Rust destructors.
    // Bound the helper too, in case the outer test fails before sending KILL.
    std::thread::sleep(std::time::Duration::from_secs(30));
    panic!("fixture interruption was not delivered");
}

fn pid_at(path: &Path) -> Option<i64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

struct Owner(std::process::Child);

impl Drop for Owner {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn interrupted_fixture_drains_detached_processes() {
    let control = tempfile::tempdir().unwrap();
    let mut owner = Owner(
        StdCommand::new(std::env::current_exe().unwrap())
            .args(["--exact", HOOK, "--ignored", "--nocapture"])
            .env(CONTROL, control.path())
            .spawn()
            .unwrap(),
    );
    let ready = control.path().join("ready");
    check_wait_until("fixture owner readiness", || {
        assert_eq!(
            owner.0.try_wait().unwrap(),
            None,
            "fixture owner exited early"
        );
        ready.exists()
    });
    let state: Value = serde_json::from_slice(&std::fs::read(ready).unwrap()).unwrap();
    let pids: Vec<i64> = serde_json::from_value(state["pids"].clone()).unwrap();
    let participants = fixture_process::capture(&pids);
    owner.0.kill().unwrap();
    assert!(!owner.0.wait().unwrap().success());
    fixture_process::assert_exited(&participants);

    let home = Path::new(state["home"].as_str().unwrap());
    let addr = state["origin"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap();
    assert!(!home.join("server/api.sock").exists());
    assert!(std::net::TcpStream::connect(addr).is_err());
    let files = || {
        ["trk.db", "trk.db-wal", "trk.db-shm", "server/server.log"].map(|file| {
            std::fs::metadata(home.join(file))
                .ok()
                .map(|meta| (meta.len(), meta.modified().unwrap()))
        })
    };
    let stopped = files();
    std::thread::sleep(std::time::Duration::from_millis(150));
    assert_eq!(files(), stopped, "retired fixture changed after shutdown");
}
