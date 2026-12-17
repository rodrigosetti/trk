//! Manual queue admission across two independent repositories in one installation.
#![allow(
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use serde_json::Value;
use trk_core::ops::ClaimOpts;
use trk_core::{Store, StoreOpts};

const ACTOR: &str = "human:fixture@example.com";
const CONFIG: &str = r#"
schema = 2
[issues]
default_type = "change"
[skill]
path = ""
[types.change]
repository = "optional"
fields = []
[routes.change]
agent = "agents.worker"
workflow = "workflows.notes"
[agents.worker]
tools = { mode = "unrestricted" }
[workflows.notes]
workspace = "repository_or_session"
deliverable = "notes"
gates = ["gates.probe", "gates.free", "gates.db", "gates.deploy", "gates.cache",
         "gates.db-deploy", "gates.deploy-db", "gates.query", "gates.query-db",
         "gates.repo", "gates.base"]
[gates.probe]
description = "Observe the service"
parameters = {}
purpose = "prerequisite"
permissions = []
timeout = "30s"
handler = { kind = "executable", argv = ["./handler"], protocol = "gate-v1" }
display = { fields = [], link_hosts = [] }
[gates.repo]
extends = "gates.probe"
locks = ["repository"]
[gates.base]
extends = "gates.probe"
locks = ["base"]
[gates.free]
extends = "gates.probe"
locks = []
[gates.db]
extends = "gates.probe"
locks = ["resource:db"]
[gates.deploy]
extends = "gates.probe"
locks = ["resource:deploy"]
[gates.cache]
extends = "gates.probe"
locks = ["resource:cache"]
[gates.db-deploy]
extends = "gates.probe"
locks = ["resource:db", "resource:deploy"]
[gates.deploy-db]
extends = "gates.probe"
locks = ["resource:deploy", "resource:db"]
[gates.query]
extends = "gates.probe"
locks = []
pool = "reports"
[gates.query-db]
extends = "gates.probe"
locks = ["resource:db"]
pool = "reports"
[compute]
default = "compute.default"
[compute.profiles.default]
harness = "harnesses.native"
[harnesses.native]
command = "/never-execute"
args = ["{{ briefing }}"]
tool_policy = { unrestricted = [] }
briefing = "arg"
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{name}"]
send = ["/usr/bin/true", "{name}", "{text}"]
[run]
base = "main"
[queue]
concurrency = 6
[queue.pools]
"#;

// Every handler remains observable until the test releases it. The timeout is
// only a deadlock watchdog, never a signal that a contender was excluded.
const HANDLER: &str = r"#!/usr/bin/env python3
import json, sys, time
from pathlib import Path

issue = json.load(sys.stdin)['context']['issue']
home = Path.home()
(home / (issue + '.entered')).touch()
deadline = time.monotonic() + 20
while not (home / (issue + '.release')).exists() and not (home / 'finish').exists():
    if time.monotonic() >= deadline:
        sys.exit('barrier timed out: ' + issue)
    time.sleep(0.02)
print(json.dumps({'protocol': 'gate-v1', 'outcome': 'pending', 'summary': 'Checked', 'facts': {}}))
";

struct Fixture(tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        fs::create_dir_all(&root).unwrap();
        let f = Self(tempfile::tempdir_in(root.canonicalize().unwrap()).unwrap());
        f.trk(&["install", "--minimal"]);
        let handler = f.0.path().join(".trk/handler");
        fs::write(&handler, HANDLER).unwrap();
        fs::set_permissions(handler, fs::Permissions::from_mode(0o700)).unwrap();
        f.capacity(2);
        for repo in ["api", "web"] {
            f.command("git")
                .args(["init", "-q", "-b", "main", repo])
                .assert()
                .success();
            f.command("git")
                .args(["-C", repo, "-c", "user.name=Fixture"])
                .args(["-c", "user.email=fixture@example.com"])
                .args(["commit", "-q", "--allow-empty", "-m", "initial"])
                .assert()
                .success();
        }
        f
    }

    fn capacity(&self, limit: usize) {
        let home = self.0.path().join(".trk");
        let next = home.join("next.toml");
        fs::write(&next, format!("{CONFIG}reports = {limit}\n")).unwrap();
        fs::rename(next, home.join("config.toml")).unwrap();
    }

    fn command(&self, exe: &str) -> assert_cmd::Command {
        let root = self.0.path();
        let mut cmd = Command::new(exe);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", root)
            .env("TMPDIR", root)
            .env("TRK_HOME", root.join(".trk"))
            .env("TRK_ACTOR", ACTOR)
            .env("GIT_CEILING_DIRECTORIES", root.parent().unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(root);
        assert_cmd::Command::from_std(cmd)
    }

    fn trk(&self, args: &[&str]) -> Value {
        let output = self
            .command(env!("CARGO_BIN_EXE_trk"))
            .arg("--json")
            .args(args)
            .timeout(Duration::from_secs(40))
            .assert()
            .success();
        let mut json: Value = serde_json::from_slice(&output.get_output().stdout).unwrap();
        json["data"].take()
    }

    fn accept(&self, repo: &str, priority: &str, gate: &str) -> String {
        self.accept_in_session(repo, priority, gate, None)
    }

    fn accept_in_session(
        &self,
        repo: &str,
        priority: &str,
        gate: &str,
        terminal: Option<&str>,
    ) -> String {
        let issue = self.trk(&["create", gate, "--repo", repo, "-p", priority]);
        let id = issue["id"].as_str().unwrap();
        Store::open(&self.0.path().join(".trk/trk.db"), StoreOpts::default())
            .unwrap()
            .write(ACTOR, false, |c| {
                c.claim(
                    id,
                    ClaimOpts {
                        terminal: Some(
                            terminal.map_or_else(|| format!("fixture-{id}"), str::to_owned),
                        ),
                        host: trk_core::system::hostname().map(str::to_owned),
                        launcher: Some("fixture".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        self.trk(&["wait", id, "--gate", gate, "--reason", "Check service"]);
        id.into()
    }

    fn active(&self, ids: &[&str]) {
        let deadline = Instant::now() + Duration::from_secs(10);
        for id in ids {
            let marker = self.0.path().join(format!("{id}.entered"));
            while !marker.exists() {
                assert!(Instant::now() < deadline, "{id} never entered: {ids:?}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // Include reservations even if the child hasn't yet written its marker.
        let queue = self.trk(&["queue", "list"]);
        let active: BTreeSet<_> = queue["executions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["issue_id"].as_str().unwrap())
            .collect();
        assert_eq!(active, ids.iter().copied().collect());
    }

    fn release(&self, id: &str) {
        fs::write(self.0.path().join(format!("{id}.release")), "").unwrap();
    }

    fn run(&self, count: usize, steps: impl FnOnce()) {
        struct Finish<'a>(&'a Path);
        impl Drop for Finish<'_> {
            fn drop(&mut self) {
                let _ = fs::write(self.0.join("finish"), "");
            }
        }
        std::thread::scope(|scope| {
            let run = scope.spawn(|| self.trk(&["queue", "run", "--all", "--no-gc"]));
            let finish = Finish(self.0.path());
            steps();
            drop(finish);
            let pass = run.join().unwrap();
            let results = pass["results"].as_array().unwrap();
            assert_eq!(results.len(), count, "{pass}");
            assert!(results.iter().all(|r| r["result"] == "retry"), "{pass}");
        });
    }
}

#[test]
fn repository_barrier_covers_its_base_but_not_a_different_repository() {
    let f = Fixture::new();
    let base = f.accept("api", "P0", "base");
    let parent = f.accept("api", "P1", "repo");
    let child = f.accept("api", "P2", "base");
    let other = f.accept("web", "P3", "base");
    f.run(4, || {
        f.active(&[&base, &other]);
        f.release(&base);
        f.active(&[&parent, &other]);
        f.release(&parent);
        f.active(&[&child, &other]);
    });
}

#[test]
fn explicit_empty_locks_still_protect_shared_terminal_and_maintenance() {
    let f = Fixture::new();
    let first = f.accept_in_session("api", "P0", "free", Some("shared"));
    let second = f.accept_in_session("web", "P1", "free", Some("shared"));
    let other = f.accept("api", "P2", "free");
    f.run(3, || {
        f.active(&[&first, &other]);
        assert_eq!(f.trk(&["queue", "run", &second, "--no-gc"])["busy"], true);
        let gc = f
            .command(env!("CARGO_BIN_EXE_trk"))
            .args(["gc", "--json"])
            .assert()
            .failure();
        let error: Value = serde_json::from_slice(&gc.get_output().stdout).unwrap();
        assert!(
            error["error"]["message"]
                .as_str()
                .unwrap()
                .contains("queue is busy"),
            "{error}"
        );
        f.release(&first);
        f.active(&[&second, &other]);
    });
}

#[test]
fn blocked_multi_lock_wait_protects_both_keys_but_not_unrelated_work() {
    let f = Fixture::new();
    let db = f.accept("api", "P0", "db");
    let both = f.accept("web", "P1", "db-deploy");
    let deploy = f.accept("api", "P2", "deploy");
    let reverse = f.accept("api", "P3", "deploy-db");
    let cache = f.accept("api", "P3", "cache");
    f.run(5, || {
        // The later deploy-only request would fit if it could overtake both.
        f.active(&[&db, &cache]);
        f.release(&db);
        f.active(&[&both, &cache]);
        f.release(&both);
        f.active(&[&deploy, &cache]);
        f.release(&deploy);
        f.active(&[&reverse, &cache]);
    });
}

#[test]
fn empty_locks_overlap_in_one_repository_but_omitted_locks_exclude_all() {
    let f = Fixture::new();
    let first = f.accept("api", "P0", "free");
    let second = f.accept("api", "P1", "free");
    let exclusive = f.accept("web", "P2", "probe");
    let later = f.accept("api", "P3", "free");
    f.run(4, || {
        f.active(&[&first, &second]);
        f.release(&first);
        f.release(&second);
        f.active(&[&exclusive]);
        f.release(&exclusive);
        f.active(&[&later]);
    });
}

#[test]
fn shared_pool_shrinks_in_flight_without_cancelling_or_refilling_too_soon() {
    let f = Fixture::new();
    let first = f.accept("api", "P0", "query-db");
    let second = f.accept("web", "P1", "query");
    let third = f.accept("api", "P2", "query");
    let free = f.accept("web", "P3", "free");
    let sentinel = f.accept("web", "P3", "db");
    f.run(5, || {
        // The unpooled gate proves the dispatcher scanned past the third query.
        f.active(&[&first, &second, &free]);
        f.capacity(1);
        f.release(&first);
        // Reusing the db key proves a refill scan ran at the reduced limit.
        f.active(&[&second, &free, &sentinel]);
        f.release(&second);
        f.active(&[&third, &free, &sentinel]);
    });
}
