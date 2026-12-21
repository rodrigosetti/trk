use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use trk_core::system::{ProcessIdentity, process_identity};

pub(crate) fn listener(home: &Path) -> i64 {
    let observation = std::fs::read(home.join("server/workers")).unwrap();
    serde_json::from_slice::<trk_core::queue::QueueSupervisor>(&observation)
        .unwrap()
        .pid
}

pub(crate) fn capture(pids: &[i64]) -> Vec<ProcessIdentity> {
    eprintln!("fixture processes before shutdown:\n{}", snapshot(pids));
    pids.iter()
        .map(|&pid| process_identity(pid).unwrap())
        .collect()
}

fn snapshot(pids: &[i64]) -> String {
    let selection = pids
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let out = Command::new("ps")
        .args(["-p", &selection, "-o", "pid,ppid,pgid,lstart,state,command"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

pub(crate) fn assert_exited(owned: &[ProcessIdentity]) {
    let remaining = |p: &ProcessIdentity| match process_identity(p.pid) {
        Some(current) => current == *p,
        // Linux containers may run a PID 1 that never reaps adopted zombies.
        // On macOS also require that the kernel has discarded the process.
        None if cfg!(target_os = "macos") => {
            let pid = rustix::process::Pid::from_raw(i32::try_from(p.pid).unwrap()).unwrap();
            rustix::process::test_kill_process(pid) != Err(rustix::io::Errno::SRCH)
        }
        None => false,
    };
    let deadline = Instant::now() + Duration::from_secs(8);
    while owned.iter().any(remaining) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let pids = owned.iter().map(|p| p.pid).collect::<Vec<_>>();
    let after = snapshot(&pids);
    eprintln!("fixture processes after shutdown:\n{after}");
    if owned.iter().any(remaining) {
        // Keep a failing test from leaving the very processes it diagnosed.
        // Never signal an unverified PID or attempt to signal a zombie.
        for process in owned {
            if process_identity(process.pid).as_ref() == Some(process) {
                let pid =
                    rustix::process::Pid::from_raw(i32::try_from(process.pid).unwrap()).unwrap();
                let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
            }
        }
        panic!("fixture survivors:\n{after}");
    }
}
