use super::*;

struct Session {
    // Stop processes before removing their temporary project.
    runner: CheckRunner,
    env: Env,
    id: String,
    output: PathBuf,
    original: Value,
}

fn live(env: &Env, args: &[&str]) -> Value {
    let output = env
        .std_cmd()
        .env_remove("TRK_NOW")
        .arg("--json")
        .args(args)
        .output()
        .unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{args:?}: {envelope}");
    envelope["data"].clone()
}

impl Session {
    fn new(tail: &str) -> Self {
        Self::launch(tail, false)
    }

    fn launch(tail: &str, local_worker: bool) -> Self {
        let env = Env::new();
        let output = env.dir.path().join("results");
        std::fs::create_dir(&output).unwrap();
        let harness = env.dir.path().join("harness.sh");
        std::fs::write(
            &harness,
            format!(
                r#"set -eu
cd '{}'
printf '%s' "$PPID" > ready.tmp
mv ready.tmp ready
while [ ! -f continue ]; do sleep 0.02; done
{tail}
"#,
                output.display()
            ),
        )
        .unwrap();
        env.configure(|config| {
            config["claims"]["agent_lease"] = "2s".into();
            config["launcher"]["use"] = toml::Value::try_from(vec!["controlled"]).unwrap();
            config["launcher"]["send_delay"] = 0.into();
            config["launcher"]["profiles"].as_table_mut().unwrap().insert("controlled".into(), toml::Value::try_from(json!({
                "start": ["sh", "-c", format!("printf '%s' \"$1\" > '{}'", output.join("shell").display()), "launch", "{shell_command}"],
                "exists": ["true"],
                "send": ["sh", "-c", format!("printf '%s\\n%s\\n' \"$1\" \"$2\" >> '{}'", output.join("delivery").display()), "send", "{name}", "{text}"],
            })).unwrap());
            config["harnesses"].as_table_mut().unwrap().insert("idle".into(), toml::Value::try_from(json!({
                "extends": "std.harnesses.omp", "command": "sh",
                "args": [harness.to_str().unwrap()],
            })).unwrap());
        });
        let id = if local_worker {
            assert!(
                StdCommand::new("git")
                    .current_dir(env.repo())
                    .args(["clone", "-q", ".", "../api"])
                    .status()
                    .unwrap()
                    .success()
            );
            let dir = env.dir.path().join("api/.trk");
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(
                dir.join("config.toml"),
                "schema = 2\n[workers.default]\nquery = 'state=open'\nslots = 1\n",
            )
            .unwrap();
            env.configure(|config| {
                config["compute"]["profiles"]["test"]["harness"] = "harnesses.idle".into();
            });
            let issue = live(
                &env,
                &["create", "Recover checkout worker", "--repo", "../api"],
            );
            let tick = live(&env, &["worker", "tick", "default", "--repo", "../api"]);
            assert_eq!(tick["attempts"][0]["issue"], issue["id"]);
            issue["id"].as_str().unwrap().to_owned()
        } else {
            let id = env.create(&["Recover original execution"]);
            let gate = env.gate(&id, "echo repair; exit 1");
            std::fs::write(output.join("gate"), gate).unwrap();
            live(&env, &["run", &id, "--harness", "harnesses.idle"]);
            id
        };
        let shell = std::fs::read_to_string(output.join("shell")).unwrap();
        let mut command = StdCommand::new("sh");
        command
            .args([
                "-c",
                "unset TRK_NOW; exec sh -c \"$1\"",
                "supervised",
                &shell,
            ])
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(output.join("stderr")).unwrap());
        let runner = CheckRunner::spawn_command(&env, command);
        check_wait_until("original supervisor bootstrap", || {
            output.join("ready").exists()
        });
        let supervisor: u32 = std::fs::read_to_string(output.join("ready"))
            .unwrap()
            .parse()
            .unwrap();
        assert_eq!(supervisor, runner.child.id());
        let original = live(&env, &["show", &id])["claim"].clone();
        Self {
            runner,
            env,
            id,
            output,
            original,
        }
    }

    fn pause_until_expired(&self) {
        self.runner.signal("-STOP");
        let lease: jiff::Timestamp = live(&self.env, &["show", &self.id])["claim"]["lease_until"]
            .as_str()
            .unwrap()
            .parse()
            .unwrap();
        while jiff::Timestamp::now() <= lease + jiff::SignedDuration::from_millis(600) {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        live(&self.env, &["note", &self.id, "sweep expired lease"]);
        assert_eq!(live(&self.env, &["show", &self.id])["state"], "open");
    }

    fn recovered(&self) -> Value {
        let mut issue = Value::Null;
        check_wait_until("automatic original-session recovery", || {
            issue = live(&self.env, &["show", &self.id]);
            issue["state"] == "claimed"
        });
        issue
    }

    fn finish(&mut self) {
        std::fs::write(self.output.join("continue"), "go").unwrap();
        assert!(
            self.runner.wait().success(),
            "{}",
            std::fs::read_to_string(self.output.join("stderr")).unwrap()
        );
    }
}

#[test]
fn scoped_worker_recovers_expired_attempt_from_its_stored_checkout() {
    let mut session = Session::launch("exit 0", true);
    let status = || {
        live(
            &session.env,
            &["worker", "status", "default", "--repo", "../api"],
        )
    };
    let original = status()["attempts"][0].clone();
    session.pause_until_expired();
    assert_eq!(status()["occupied"], 0);
    session.runner.signal("-CONT");
    let recovered = session.recovered();
    assert_eq!(recovered["claim"]["authority_generation"], 2);
    let resumed = status();
    assert_eq!(resumed["occupied"], 1);
    for field in ["id", "worker", "run_id", "actor"] {
        assert_eq!(resumed["attempts"][0][field], original[field]);
    }
    session.finish();
}

#[test]
fn original_supervisor_automatically_recovers_and_preserves_lifecycle_and_wake_route() {
    let mut session = Session::new(
        r#"
trk renew "$TRK_ISSUE" --json > renewed
trk note "$TRK_ISSUE" 'continuing in place' --json > noted
trk wait "$TRK_ISSUE" --reason verification --gate "$(cat gate)" --json > waiting
trk queue run "$TRK_ISSUE" --no-gc --json > checked
trk show "$TRK_ISSUE" --with all --json > history
trk renew "$TRK_ISSUE" --json > renewed_again
trk close "$TRK_ISSUE" -m finished --json > closed
"#,
    );
    session.pause_until_expired();
    session.runner.signal("-CONT");
    let recovered = session.recovered();
    assert_eq!(recovered["claim"]["authority_generation"], 2);
    for field in [
        "actor", "run_id", "worktree", "host", "agent", "terminal", "launcher",
    ] {
        assert_eq!(
            recovered["claim"][field], session.original[field],
            "{field}"
        );
    }
    let stale = session
        .env
        .cmd()
        .env_remove("TRK_NOW")
        .env("TRK_ACTOR", session.original["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", session.original["run_id"].as_str().unwrap())
        .env("TRK_AUTHORITY_GENERATION", "1")
        .args(["--json", "renew", &session.id])
        .output()
        .unwrap();
    assert!(!stale.status.success());
    session.finish();
    let history: Value =
        serde_json::from_slice(&std::fs::read(session.output.join("history")).unwrap()).unwrap();
    assert_eq!(history["data"]["wake_count"], 1);
    assert_eq!(history["data"]["claims"].as_array().unwrap().len(), 3);
    assert_eq!(
        history["data"]["claim"]["run_id"],
        session.original["run_id"]
    );
    let checked: Value =
        serde_json::from_slice(&std::fs::read(session.output.join("checked")).unwrap()).unwrap();
    assert_eq!(checked["data"]["results"][0]["result"], "woken");
    let delivery = std::fs::read_to_string(session.output.join("delivery")).unwrap();
    assert!(delivery.contains(session.original["terminal"].as_str().unwrap()));
    assert!(delivery.contains("Your claim has been restored"));
    assert_eq!(
        live(&session.env, &["show", &session.id])["state"],
        "closed"
    );
}

#[test]
fn replacement_claim_stops_original_harness_without_adopting_or_releasing_replacement() {
    let mut session = Session::new("exit 0");
    session.pause_until_expired();
    let replacement = live(
        &session.env,
        &["claim", &session.id, "--as", "agent:omp:replacement"],
    );
    session.runner.signal("-CONT");
    assert!(!session.runner.wait().success());
    let current = live(&session.env, &["show", &session.id]);
    assert_eq!(current["claim"], replacement["claim"]);
    assert!(
        std::fs::read_to_string(session.output.join("stderr"))
            .unwrap()
            .contains("ownership of")
    );
}

#[test]
fn copied_actor_run_and_terminal_cannot_rebind_the_original_supervisor() {
    let mut session = Session::new("trk close \"$TRK_ISSUE\" --json > closed");
    let output = session
        .env
        .cmd()
        .env_remove("TRK_NOW")
        .env("TRK_ACTOR", session.original["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", session.original["run_id"].as_str().unwrap())
        .env(
            "HC_TERMINAL_ID",
            session.original["terminal"].as_str().unwrap(),
        )
        .args([
            "session",
            "supervise",
            "--issue",
            &session.id,
            "--actor",
            session.original["actor"].as_str().unwrap(),
            "--",
            "true",
        ])
        .output()
        .unwrap();
    assert!(
        !output.status.success(),
        "another supervisor rebound the original run"
    );
    session.finish();
}

#[test]
fn waiting_and_same_run_wakes_are_not_ownership_loss() {
    let mut session = Session::new(
        r#"
trk wait "$TRK_ISSUE" --reason verification --gate "$(cat gate)" --json > waiting
while [ ! -f wake ]; do sleep 0.02; done
trk renew "$TRK_ISSUE" --json > renewed
trk close "$TRK_ISSUE" --json > closed
"#,
    );
    std::fs::write(session.output.join("continue"), "go").unwrap();
    check_wait_until("original session waiting", || {
        session.output.join("waiting").exists()
            && live(&session.env, &["show", &session.id])["state"] == "waiting"
    });
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(session.runner.child.try_wait().unwrap().is_none());
    let checked = live(&session.env, &["queue", "run", &session.id, "--no-gc"]);
    assert_eq!(checked["results"][0]["result"], "woken");
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(session.runner.child.try_wait().unwrap().is_none());
    std::fs::write(session.output.join("wake"), "go").unwrap();
    assert!(session.runner.wait().success());
}

#[test]
fn temporary_database_failure_retries_without_killing_or_replacing_session() {
    let mut session = Session::new("trk close \"$TRK_ISSUE\" --json > closed");
    let conn = rusqlite::Connection::open(session.env.trk_dir().join("trk.db")).unwrap();
    // An isolated fixture fault makes renewal fail immediately, avoiding a long
    // busy timeout while exercising the supervisor's actual error branch.
    conn.execute_batch("CREATE TRIGGER fail_renew BEFORE UPDATE OF lease_until ON claim BEGIN SELECT RAISE(ABORT, 'temporary renewal fault'); END;").unwrap();
    check_wait_until("renewal error surfaced", || {
        std::fs::read_to_string(session.output.join("stderr"))
            .unwrap()
            .contains("session lease renewal failed")
    });
    assert!(session.runner.child.try_wait().unwrap().is_none());
    conn.execute_batch("DROP TRIGGER fail_renew;").unwrap();
    check_wait_until("renewal after transient fault", || {
        live(&session.env, &["show", &session.id])["claim"]["lease_until"]
            != session.original["lease_until"]
    });
    session.finish();
}
