use super::*;
use std::os::unix::fs::PermissionsExt;

struct Rex {
    e: Env,
    project: PathBuf,
    bin: PathBuf,
}

impl Rex {
    fn new(schema2: bool, nested: bool, worktree: bool) -> Self {
        let e = Env::named();
        let project = if nested {
            let project = e.repo().join("services/api");
            std::fs::create_dir_all(&project).unwrap();
            std::fs::write(project.join("tracked"), "nested project").unwrap();
            for args in [
                vec!["add", "services/api/tracked"],
                vec![
                    "-c",
                    "user.name=test",
                    "-c",
                    "user.email=test@example.com",
                    "commit",
                    "-qm",
                    "nested project",
                ],
            ] {
                assert!(
                    StdCommand::new("git")
                        .current_dir(e.repo())
                        .args(args)
                        .status()
                        .unwrap()
                        .success()
                );
            }
            std::fs::rename(e.trk_dir(), project.join(".trk")).unwrap();
            project
        } else {
            e.repo()
        };
        let bin = e.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let script = bin.join("rex");
        std::fs::write(&script, include_str!("rex_server.py")).unwrap();
        std::fs::set_permissions(script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config_path = project.join(".trk/config.toml");
        let mut config: toml::Value = if schema2 {
            toml::from_str(
                r#"
schema = 2
[issues]
prefix = "orch"
default_type = "research"
[types.research]
fields = []
[routes.research]
agent = "agents.worker"
workflow = "workflows.work"
[agents.worker]
instructions = ["prompts.role"]
tools = { mode = "unrestricted" }
[prompts.role]
source = "inline"
text = "Exercise Rex admission."
[workflows.work]
workspace = "project_root"
deliverable = "notes"
[compute]
default = "compute.normal"
[compute.profiles.normal]
harness = "harnesses.codex"
[harnesses.codex]
command = "sh"
args = []
tool_policy = { unrestricted = [] }
briefing = "arg"
[launcher]
use = ["local-rex"]
[launcher.profiles.local-rex]
driver = "rex"
server = "unix:///fixture/rex.sock"
"#,
            )
            .unwrap()
        } else {
            toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap()
        };
        let shell = format!(
            "printf '%s\\n' \"$PWD|$1\" >> {}; sleep 0.1",
            trk_agent::harness::sh_quote(&e.dir.path().join("executions").to_string_lossy())
        );
        let argv = json!([
            "-c",
            shell,
            "fixture",
            "literal ; $(not-a-command) with spaces",
            "{{ briefing }}"
        ]);
        if schema2 {
            config["harnesses"]["codex"]["args"] = toml::Value::try_from(argv).unwrap();
            if worktree {
                config["workflows"]["work"]["workspace"] = "issue_worktree".into();
                config["workflows"]["work"]["deliverable"] = "branch".into();
            }
        } else {
            config["launcher"] = toml::Value::try_from(json!({
                "use": ["local-rex", "fallback"],
                "local-rex": {"driver": "rex", "server": "unix:///fixture/rex.sock"},
                "fallback": {"start": ["sh", "-c", "exit 99"]}
            }))
            .unwrap();
            config["harness"]["prefer"] = toml::Value::try_from(vec!["codex"]).unwrap();
            config["harness"]["codex"]["command"] = "sh".into();
            config["harness"]["codex"]["args"] = toml::Value::try_from(argv).unwrap();
            config["harness"]["codex"]["model_args"] = toml::Value::Array(vec![]);
            let type_path = project.join(".trk/types/research.toml");
            let mut typ: toml::Value =
                toml::from_str(&std::fs::read_to_string(&type_path).unwrap()).unwrap();
            typ["worktree"] = worktree.into();
            std::fs::write(type_path, toml::to_string(&typ).unwrap()).unwrap();
        }
        std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        Self { e, project, bin }
    }

    fn cmd(&self) -> StdCommand {
        let mut command = self.e.std_cmd();
        command
            .current_dir(&self.project)
            .env("TRK_DIR", self.project.join(".trk"))
            .env_remove("TRK_NOW")
            .env_remove("REX_BLOCK")
            .env("TRK_TEST_REX", self.e.dir.path())
            .env(
                "PATH",
                format!("{}:{}", self.bin.display(), std::env::var("PATH").unwrap()),
            );
        command
    }

    fn response(&self, args: &[&str]) -> (bool, Value) {
        let output = self.cmd().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|e| panic!("{args:?}: {e}: {output:?}"));
        (output.status.success(), value)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (success, value) = self.response(args);
        assert!(success, "{args:?}: {value:#}");
        value["data"].clone()
    }

    fn issue(&self) -> String {
        self.ok(&["create", "Same title", "--type", "research"])["id"]
            .as_str()
            .unwrap()
            .into()
    }

    fn mode(&self, mode: &str) {
        std::fs::write(self.e.dir.path().join("mode"), mode).unwrap();
    }

    fn state(&self) -> Value {
        std::fs::read(self.e.dir.path().join("state"))
            .ok()
            .map(|bytes| serde_json::from_slice(&bytes).unwrap())
            .unwrap_or_else(|| json!({"calls": [], "sessions": [], "windows": [], "blocks": [], "requests": [], "closed_blocks": []}))
    }

    fn executions(&self) -> Vec<String> {
        std::fs::read_to_string(self.e.dir.path().join("executions"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn replay(&self, interval: &str) {
        let output = StdCommand::new(self.bin.join("rex"))
            .env("TRK_TEST_REX", self.e.dir.path())
            .args(["fixture-replay", interval])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    fn worker(&self) {
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(self.project.join(".trk/config.toml"))
            .unwrap();
        writeln!(
            config,
            "\n[workers.research]\nquery = 'type=research'\nslots = 1"
        )
        .unwrap();
    }

    fn save_state(&self, state: &Value) {
        std::fs::write(
            self.e.dir.path().join("state"),
            serde_json::to_vec(state).unwrap(),
        )
        .unwrap();
    }

    fn requests(&self, method: &str) -> Vec<Value> {
        self.state()["requests"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|request| request["method"] == method)
            .map(|request| request["payload"].clone())
            .collect()
    }

    fn history(&self, id: &str) -> Value {
        self.ok(&["show", id, "--with", "claims,runs,notes,events"])
    }

    fn store(&self) -> trk_core::Store {
        trk_core::Store::open(&self.project.join(".trk/trk.db"), Default::default()).unwrap()
    }

    fn launch_claim(&self, worker: bool, phase: &str) -> String {
        // The ordinary harness exits and releases its claim. Stop before bootstrap
        // and model durable registration/spawn instead, without a live subprocess.
        self.mode("before-registration");
        let id = self.issue();
        if worker {
            self.ok(&["worker", "tick", "research"]);
        } else {
            self.ok(&["run", &id]);
        }
        let shown = self.history(&id);
        let run = &shown["runs"][0];
        if phase != "pending" {
            self.store()
                .write(run["actor"].as_str().unwrap(), false, |c| {
                    c.rex_register(
                        run["id"].as_str().unwrap(),
                        run["rex"]["block_id"].as_str().unwrap(),
                    )?;
                    if phase == "started" {
                        c.rex_started(run["id"].as_str().unwrap())?;
                    }
                    Ok(())
                })
                .unwrap();
        }
        self.mode("");
        id
    }

    fn close_claim(&self, id: &str) {
        let shown = self.history(id);
        self.store()
            .write(shown["runs"][0]["actor"].as_str().unwrap(), false, |c| {
                c.close(id, "done", None, false)
            })
            .unwrap();
    }

    fn automatic_gc(&self) {
        let path = self.project.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config
            .as_table_mut()
            .unwrap()
            .entry("queue")
            .or_insert_with(|| toml::Value::Table(Default::default()))["gc_grace"] = "0".into();
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    }

    fn collect(&self, id: &str, automatic: bool, dry_run: bool) -> Value {
        let mut args = if automatic {
            vec!["queue", "run"]
        } else {
            vec!["gc", id]
        };
        if dry_run {
            args.push("--dry-run");
        }
        if automatic {
            // Stored closure times round to whole seconds and can be slightly
            // ahead of wall time. Exercise zero grace without timing races.
            let closed: jiff::Timestamp = self.history(id)["closed_at"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            let output = self
                .cmd()
                .env(
                    "TRK_NOW",
                    (closed + jiff::SignedDuration::from_secs(1)).to_string(),
                )
                .arg("--json")
                .args(&args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let value: Value = serde_json::from_slice(&output.stdout).unwrap();
            value["data"]["gc"].clone()
        } else {
            self.ok(&args)
        }
    }

    fn move_with_user_blocks(&self) -> (String, Vec<Value>) {
        let mut state = self.state();
        let original = state["blocks"][0].clone();
        let session = "session:44444444-4444-4444-8444-444444444444";
        let window = "window:55555555-5555-4555-8555-555555555555";
        state["sessions"].as_array_mut().unwrap().push(json!({
            "id": session, "payload": {"label": "User workspace"}
        }));
        state["windows"][0]["payload"]["session_id"] = session.into();
        state["windows"][0]["payload"]["label"] = "Renamed tab".into();
        state["windows"][0]["reply"]["window_id"] = window.into();
        state["blocks"][0]["session_id"] = session.into();
        state["blocks"][0]["window_id"] = window.into();
        state["blocks"][0]["label"] = "Renamed owned pane".into();
        let survivors = vec![
            json!({
                "kind": "block",
                "block_id": "block:66666666-6666-4666-8666-666666666666",
                "session_id": session,
                "window_id": window,
                "label": "User split"
            }),
            json!({
                "kind": "block",
                "block_id": "block:77777777-7777-4777-8777-777777777777",
                "session_id": original["session_id"],
                "window_id": original["window_id"],
                "label": original["label"]
            }),
        ];
        state["windows"].as_array_mut().unwrap().push(json!({
            "block_id": survivors[1]["block_id"],
            "reply": {"window_id": original["window_id"]},
            "payload": {"session_id": original["session_id"], "label": original["label"]}
        }));
        state["blocks"]
            .as_array_mut()
            .unwrap()
            .extend(survivors.iter().cloned());
        self.save_state(&state);
        (session.into(), survivors)
    }
}

#[test]
fn rex_concurrent_first_starts_share_binding_without_title_identity() {
    let rex = Rex::new(false, false, false);
    let first = rex.issue();
    let second = rex.issue();
    let a = rex
        .cmd()
        .args(["--json", "run", &first])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let b = rex
        .cmd()
        .args(["--json", "run", &second])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    for child in [a, b] {
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let state = rex.state();
    assert_eq!(state["sessions"].as_array().unwrap().len(), 1);
    let windows = state["windows"].as_array().unwrap();
    assert_eq!(windows.len(), 2);
    assert_eq!(
        windows[0]["payload"]["session_id"],
        windows[1]["payload"]["session_id"]
    );
    assert_ne!(windows[0]["block_id"], windows[1]["block_id"]);
    assert_eq!(rex.executions().len(), 2);
}

#[test]
fn rex_lost_success_reply_and_expired_replay_execute_one_harness() {
    for schema2 in [false, true] {
        for mode in ["lost-reply", "reordered-reply"] {
            let rex = Rex::new(schema2, false, false);
            rex.mode(mode);
            let id = rex.issue();
            let started = rex.ok(&["run", &id]);
            let run = &rex.ok(&["show", &id, "--with", "runs"])["runs"][0];
            assert_eq!(run["rex"]["registered"], true);
            assert_eq!(started["terminal"], run["rex"]["block_id"]);
            rex.replay("inside");
            rex.replay("outside");
            rex.replay("same");
            assert_eq!(rex.executions().len(), 1);
            assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
        }
    }
}

#[test]
fn rex_crashes_preserve_claim_and_worker_capacity_without_blind_retry() {
    for worker in [false, true] {
        for registered in [false, true] {
            let rex = Rex::new(false, false, false);
            if worker {
                rex.worker();
            }
            rex.mode(if registered {
                "after-registration"
            } else {
                "lost-before-registration"
            });
            let id = rex.issue();
            let args = if worker {
                vec!["worker", "tick", "research"]
            } else {
                vec!["run", &id]
            };
            let (success, result) = rex.response(&args);
            assert_eq!(success, registered, "{result:#}");
            let shown = rex.ok(&["show", &id, "--with", "runs"]);
            let run = &shown["runs"][0];
            if registered {
                // Model a process killed after its durable registration but before exec.
                let mut store =
                    trk_core::Store::open(&rex.project.join(".trk/trk.db"), Default::default())
                        .unwrap();
                store
                    .write(run["actor"].as_str().unwrap(), false, |c| {
                        c.rex_register(
                            run["id"].as_str().unwrap(),
                            rex.state()["windows"][0]["block_id"].as_str().unwrap(),
                        )
                    })
                    .unwrap();
                rex.replay("same");
                rex.replay("outside");
            }
            assert!(rex.executions().is_empty());
            // Both immediate and post-lease CLI retries retain the same intent.
            let retry = rex.response(&args);
            if !worker {
                assert!(!retry.0);
            }
            let output = rex
                .cmd()
                .env("TRK_NOW", "2099-01-01T00:00:00Z")
                .args([
                    "--json",
                    "note",
                    &id,
                    "lease expiry must not duplicate launch",
                ])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let shown = rex.ok(&["show", &id, "--with", "runs"]);
            assert_eq!(shown["state"], "claimed");
            assert_eq!(shown["runs"][0]["phase"], "launching");
            assert_eq!(shown["claim"]["run_id"], run["id"]);
            assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
            if worker {
                assert_eq!(
                    rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
                    1
                );
            }
            if !registered {
                rex.replay("inside");
                assert!(rex.executions().is_empty());
                rex.replay("outside");
                rex.replay("same");
                assert_eq!(rex.executions().len(), 1);
            }
        }
    }
}

#[test]
fn rex_preflight_releases_admission_and_never_uses_fallback() {
    for mode in [
        "old-api",
        "wrong-server",
        "unavailable",
        "missing-capability",
    ] {
        for worker in [false, true] {
            let rex = Rex::new(false, false, false);
            if worker {
                rex.worker();
            }
            rex.mode(mode);
            let id = rex.issue();
            let args = if worker {
                vec!["worker", "tick", "research"]
            } else {
                vec!["run", &id]
            };
            let (success, response) = rex.response(&args);
            assert!(!success, "{response:#}");
            assert!(
                response.to_string().contains("not_launched"),
                "{response:#}"
            );
            assert_eq!(rex.ok(&["show", &id])["state"], "open");
            assert!(rex.state()["sessions"].as_array().unwrap().is_empty());
            if worker {
                assert_eq!(
                    rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
                    0
                );
            }
        }
    }
}

#[test]
fn rex_dry_run_and_missing_cli_are_safe_and_actionable() {
    for schema2 in [false, true] {
        let rex = Rex::new(schema2, false, false);
        let id = rex.issue();
        let database = rex.project.join(".trk/trk.db");
        let before = std::fs::read(&database).unwrap();
        rex.ok(&["run", &id, "--dry-run"]);
        if !schema2 {
            rex.worker();
            rex.ok(&["worker", "tick", "research", "--dry-run"]);
        }
        assert_eq!(before, std::fs::read(&database).unwrap());
        assert!(rex.state()["calls"].as_array().unwrap().is_empty());
        let output = rex
            .cmd()
            .env("PATH", "/usr/bin:/bin")
            .args(["--json", "run", &id])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(response.to_string().contains("Rex"), "{response:#}");
        assert_eq!(rex.ok(&["show", &id])["state"], "open");
    }
}

#[test]
fn rex_validates_nested_and_worktreeless_cwd_and_preserves_argv() {
    for nested in [false, true] {
        for worktree in [false, true] {
            let rex = Rex::new(false, nested, worktree);
            let id = rex.issue();
            let started = rex.ok(&["run", &id]);
            let cwd = if worktree {
                let root = PathBuf::from(started["worktree"].as_str().unwrap());
                if nested {
                    root.join("services/api")
                } else {
                    root
                }
            } else {
                rex.project.clone()
            }
            .canonicalize()
            .unwrap();
            assert_eq!(
                rex.executions(),
                vec![format!(
                    "{}|literal ; $(not-a-command) with spaces",
                    cwd.display()
                )]
            );
            let state = rex.state();
            assert_eq!(
                state["windows"][0]["payload"]["layout"]["block"]["options"]["cwd"],
                cwd.to_string_lossy().as_ref()
            );
        }
    }
    for mode in ["wrong-cwd", "server-restart"] {
        let rex = Rex::new(false, false, false);
        rex.mode(mode);
        let id = rex.issue();
        rex.ok(&["run", &id]);
        assert!(rex.executions().is_empty());
        let shown = rex.ok(&["show", &id, "--with", "runs"]);
        assert_eq!(shown["runs"][0]["phase"], "launching");
        assert_eq!(shown["runs"][0]["rex"]["registered"], false);
    }
}

#[test]
fn rex_lost_project_creation_response_never_creates_a_replacement() {
    let rex = Rex::new(false, false, false);
    rex.mode("lost-session");
    let first = rex.issue();
    assert!(!rex.response(&["run", &first]).0);
    let second = rex.issue();
    assert!(!rex.response(&["run", &second]).0);
    assert_eq!(rex.state()["sessions"].as_array().unwrap().len(), 1);
    assert!(rex.state()["windows"].as_array().unwrap().is_empty());
    assert!(rex.executions().is_empty());
}

#[test]
fn rex_omp_wrapper_is_refused_before_launch_or_lease_handoff() {
    let rex = Rex::new(true, false, false);
    let path = rex.project.join(".trk/config.toml");
    let config = std::fs::read_to_string(&path)
        .unwrap()
        .replace("codex", "omp");
    std::fs::write(path, config).unwrap();
    let issue = rex.issue();
    let (success, response) = rex.response(&["run", &issue]);
    assert!(!success, "{response}");
    assert_eq!(response["error"]["code"], "config_invalid");
    assert!(
        response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("native omp")
    );
    assert!(rex.executions().is_empty());
    assert!(rex.state()["windows"].as_array().unwrap().is_empty());
    let view = rex.ok(&["show", &issue]);
    assert_eq!(view["state"], "open");
    assert!(view["claim"].is_null());
}

fn rex_gc_issue<'a>(data: &'a Value, id: &str) -> &'a Value {
    data["issues"]
        .as_array()
        .unwrap_or_else(|| panic!("missing GC issues: {data:#}"))
        .iter()
        .find(|issue| issue["id"] == id)
        .unwrap_or_else(|| panic!("missing {id} in {data:#}"))
}

#[test]
fn rex_manual_and_queued_gc_close_only_the_owned_moved_block_and_preserve_history() {
    for (automatic, phase) in [
        (false, "pending"),
        (false, "started"),
        (true, "pending"),
        (true, "started"),
    ] {
        let rex = Rex::new(false, false, false);
        rex.automatic_gc();
        let id = rex.launch_claim(false, phase);
        rex.close_claim(&id);
        let before = rex.history(&id);
        let block = before["runs"][0]["rex"]["block_id"].clone();
        let (session, survivors) = rex.move_with_user_blocks();
        let inventory = rex.state();

        let data = rex.collect(&id, automatic, false);
        assert_eq!(rex_gc_issue(&data, &id)["session"]["status"], "removed");
        assert_eq!(rex.state()["blocks"], json!(survivors));
        assert_eq!(rex.state()["sessions"], inventory["sessions"]);
        assert_eq!(rex.state()["windows"], inventory["windows"]);
        assert_eq!(
            rex.requests("block.close"),
            [json!({"session_id": session, "block_id": block})]
        );
        assert!(
            rex.requests("target.resolve")
                .iter()
                .all(|payload| { payload == &json!({"kinds": ["block"], "queries": [block]}) })
        );
        let after = rex.history(&id);
        for field in ["state", "close_reason", "closed_at", "claims", "runs"] {
            assert_eq!(after[field], before[field], "{field}");
        }
        let notes = after["notes"].as_array().unwrap();
        let old_notes = before["notes"].as_array().unwrap();
        assert!(old_notes.iter().all(|note| notes.contains(note)));
        assert_eq!(notes.len(), old_notes.len() + 1);
        let events = after["events"].as_array().unwrap();
        let old_events = before["events"].as_array().unwrap();
        assert!(old_events.iter().all(|event| events.contains(event)));

        let repeated = rex.collect(&id, automatic, false);
        if !automatic {
            assert_eq!(rex_gc_issue(&repeated, &id)["session"]["status"], "absent");
        }
        assert_eq!(rex.history(&id), after);
        assert_eq!(rex.state()["blocks"], json!(survivors));
        assert_eq!(rex.requests("block.close").len(), 1);
    }
}

#[test]
fn rex_manual_and_queued_gc_dry_runs_preserve_database_history_and_every_block() {
    for automatic in [false, true] {
        let rex = Rex::new(false, false, false);
        rex.automatic_gc();
        let id = rex.launch_claim(false, "started");
        rex.close_claim(&id);
        rex.move_with_user_blocks();
        let shown = rex.history(&id);
        let blocks = rex.state()["blocks"].clone();
        let database = rex.project.join(".trk/trk.db");
        let bytes = std::fs::read(&database).unwrap();

        let data = rex.collect(&id, automatic, true);
        assert_eq!(data["dry_run"], true);
        let session = &rex_gc_issue(&data, &id)["session"];
        assert_eq!(session["status"], "removed");
        assert!(
            session["reason"]
                .as_str()
                .unwrap()
                .starts_with("would remove "),
            "{session:#}"
        );
        assert_eq!(std::fs::read(database).unwrap(), bytes);
        assert_eq!(rex.history(&id), shown);
        assert_eq!(rex.state()["blocks"], blocks);
        assert!(rex.requests("block.close").is_empty());
    }
}

#[test]
fn rex_manual_and_queued_gc_exclude_active_waiting_and_reopened_issues() {
    for automatic in [false, true] {
        let rex = Rex::new(false, false, false);
        rex.automatic_gc();
        let active = rex.launch_claim(false, "started");
        let waiting = rex.launch_claim(false, "started");
        let shown = rex.history(&waiting);
        rex.store()
            .write(shown["runs"][0]["actor"].as_str().unwrap(), false, |c| {
                c.wait(
                    &waiting,
                    trk_core::ops::WaitOpts {
                        reason: Some("Human decision".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let reopened = rex.launch_claim(false, "started");
        rex.close_claim(&reopened);
        rex.ok(&["reopen", &reopened, "-m", "Continue work"]);
        let before = [&active, &waiting, &reopened].map(|id| rex.history(id));
        let blocks = rex.state()["blocks"].clone();

        if automatic {
            rex.ok(&["queue", "run"]);
        } else {
            rex.ok(&["gc", &active, &waiting, &reopened, "--abandoned"]);
        }
        for (id, shown) in [&active, &waiting, &reopened].into_iter().zip(before) {
            assert_eq!(rex.history(id), shown);
        }
        assert_eq!(rex.state()["blocks"], blocks);
        assert!(rex.requests("block.close").is_empty());
    }
}

#[test]
fn rex_gc_protects_the_caller_and_other_active_or_waiting_claims() {
    for protection in ["caller", "active", "waiting"] {
        let rex = Rex::new(false, false, false);
        let id = rex.launch_claim(false, "started");
        rex.close_claim(&id);
        let shown = rex.history(&id);
        let block = shown["runs"][0]["rex"]["block_id"].as_str().unwrap();
        if protection != "caller" {
            let other = rex.issue();
            rex.store()
                .write("human:alice@example.com", false, |c| {
                    c.claim(
                        &other,
                        trk_core::ops::ClaimOpts {
                            terminal: Some(block.into()),
                            host: Some(shown["claims"][0]["host"].as_str().unwrap().into()),
                            launcher: Some("local-rex".into()),
                            ..Default::default()
                        },
                    )?;
                    if protection == "waiting" {
                        c.wait(
                            &other,
                            trk_core::ops::WaitOpts {
                                reason: Some("Still using this pane".into()),
                                ..Default::default()
                            },
                        )?;
                    }
                    Ok(())
                })
                .unwrap();
        }
        let blocks = rex.state()["blocks"].clone();
        let mut command = rex.cmd();
        if protection == "caller" {
            command.env("REX_BLOCK", block);
        }
        let output = command.args(["--json", "gc", &id]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            rex_gc_issue(&value["data"], &id)["session"]["status"],
            "skipped"
        );
        assert_eq!(rex.state()["blocks"], blocks);
        assert!(rex.requests("block.close").is_empty());
    }
}

#[test]
fn rex_unknown_liveness_never_reaps_or_collects_a_block() {
    for automatic in [false, true] {
        for mode in [
            "unavailable",
            "server-restart",
            "wrong-server",
            "wrong-host",
            "malformed-whoami",
            "malformed-resolve",
            "ambiguous-resolve",
            "wrong-query",
            "wrong-kind",
            "wrong-block",
            "missing-session",
        ] {
            let rex = Rex::new(false, false, false);
            rex.automatic_gc();
            let id = rex.launch_claim(false, "started");
            let claim = rex.history(&id)["claim"].clone();
            let blocks = rex.state()["blocks"].clone();
            rex.mode(mode);

            let sessions = rex.ok(&["sessions"]);
            let session = sessions
                .as_array()
                .unwrap()
                .iter()
                .find(|session| session["issue"] == id)
                .unwrap();
            assert!(session["session_alive"].is_null(), "{mode}: {sessions:#}");
            assert!(
                session["terminal_presence"].is_null(),
                "{mode}: {sessions:#}"
            );
            assert!(session["harness_ready"].is_null(), "{mode}: {sessions:#}");
            assert!(session["recovery"].is_null(), "{mode}: {sessions:#}");
            assert_eq!(rex.ok(&["reap"]), json!([]), "{mode}");
            assert_eq!(rex.history(&id)["claim"], claim, "{mode}");
            rex.close_claim(&id);
            let before = rex.history(&id);
            let data = if automatic {
                rex.collect(&id, true, false)
            } else {
                let (success, response) = rex.response(&["gc", &id]);
                assert!(!success, "{mode}: {response:#}");
                response["error"]["gc"].clone()
            };
            assert_eq!(
                rex_gc_issue(&data, &id)["session"]["status"],
                "skipped",
                "{mode}: {data:#}"
            );
            assert_eq!(rex.history(&id), before, "{mode}");
            assert_eq!(rex.state()["blocks"], blocks, "{mode}");
            assert!(rex.requests("block.close").is_empty(), "{mode}");
        }
    }
}

#[test]
fn rex_gc_uses_recorded_identity_after_launcher_profile_removal_or_change() {
    for schema2 in [false, true] {
        for removed in [false, true] {
            let rex = Rex::new(schema2, false, false);
            let id = rex.launch_claim(false, "started");
            rex.close_claim(&id);
            let block = rex.history(&id)["runs"][0]["rex"]["block_id"].clone();
            let path = rex.project.join(".trk/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            config["launcher"]["use"] = toml::Value::Array(vec![]);
            let profiles = if schema2 {
                config["launcher"]["profiles"].as_table_mut().unwrap()
            } else {
                config["launcher"].as_table_mut().unwrap()
            };
            if removed {
                profiles.remove("local-rex");
            } else {
                profiles.get_mut("local-rex").unwrap()["server"] =
                    "unix:///different/rex.sock".into();
            }
            std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();

            let data = rex.collect(&id, false, false);
            assert_eq!(rex_gc_issue(&data, &id)["session"]["status"], "removed");
            assert!(rex.state()["blocks"].as_array().unwrap().is_empty());
            assert_eq!(rex.requests("block.close")[0]["block_id"], block);
        }
    }
}

#[test]
fn rex_reap_releases_known_missing_started_workers_but_retains_pending_reservations() {
    for phase in ["pending", "registered", "started"] {
        let rex = Rex::new(false, false, false);
        rex.worker();
        let id = rex.launch_claim(true, phase);
        rex.issue();
        let shown = rex.history(&id);
        let occupied = rex.ok(&["worker", "tick", "research", "--dry-run"]);
        assert_eq!(occupied["occupied"], 1);
        let mut state = rex.state();
        state["blocks"] = json!([]);
        rex.save_state(&state);

        let reaped = rex.ok(&["reap"]);
        let after = rex.history(&id);
        let worker = rex.ok(&["worker", "tick", "research", "--dry-run"]);
        if phase == "started" {
            assert_eq!(reaped.as_array().unwrap().len(), 1, "{reaped:#}");
            assert_eq!(after["state"], "open");
            assert!(after["claim"].is_null());
            assert_eq!(worker["occupied"], 0);
        } else {
            assert_eq!(reaped, json!([]));
            assert_eq!(after, shown);
            assert_eq!(worker["occupied"], 1);
            assert_eq!(worker["attempts"], occupied["attempts"]);
            let tick = rex.ok(&["worker", "tick", "research"]);
            assert_eq!(tick["occupied"], 1);
            assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
        }
        assert!(rex.requests("block.close").is_empty());
        assert!(rex.executions().is_empty());
    }
}

#[test]
fn rex_queued_gc_waits_for_closure_grace_before_closing_the_owned_block() {
    let rex = Rex::new(false, false, false);
    rex.automatic_gc();
    let path = rex.project.join(".trk/config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    config["queue"]["gc_grace"] = "1h".into();
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    let id = rex.launch_claim(false, "started");
    rex.close_claim(&id);
    let before = rex.history(&id);
    let closed: jiff::Timestamp = before["closed_at"].as_str().unwrap().parse().unwrap();
    let blocks = rex.state()["blocks"].clone();

    for (age, eligible) in [(3599, false), (3600, true)] {
        let now = closed + jiff::SignedDuration::from_secs(age);
        let output = rex
            .cmd()
            .env("TRK_NOW", now.to_string())
            .args(["--json", "queue", "run"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        if eligible {
            assert_eq!(
                rex_gc_issue(&value["data"]["gc"], &id)["session"]["status"],
                "removed"
            );
            assert!(rex.state()["blocks"].as_array().unwrap().is_empty());
            assert_eq!(rex.requests("block.close").len(), 1);
        } else {
            assert!(value["data"].get("gc").is_none(), "{value:#}");
            assert_eq!(rex.history(&id), before);
            assert_eq!(rex.state()["blocks"], blocks);
            assert!(rex.requests("block.close").is_empty());
        }
    }
}

#[test]
fn rex_gc_retains_an_unidentified_launch_without_terminal_registration() {
    let rex = Rex::new(false, false, false);
    rex.mode("lost-before-registration");
    let id = rex.issue();
    assert!(!rex.response(&["run", &id]).0);
    rex.close_claim(&id);
    let before = rex.history(&id);
    assert!(before["runs"][0]["rex"]["block_id"].is_null());
    let blocks = rex.state()["blocks"].clone();
    for dry_run in [true, false, false] {
        let data = rex.collect(&id, false, dry_run);
        assert_eq!(rex_gc_issue(&data, &id)["session"]["status"], "skipped");
        assert_eq!(rex_gc_issue(&data, &id)["session_dir"]["status"], "skipped");
        assert_eq!(rex.history(&id), before);
        assert_eq!(rex.state()["blocks"], blocks);
    }
    assert!(rex.requests("block.close").is_empty());
}
