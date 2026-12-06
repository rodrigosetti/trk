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
            .unwrap_or_else(|| json!({"calls": [], "sessions": [], "windows": []}))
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
