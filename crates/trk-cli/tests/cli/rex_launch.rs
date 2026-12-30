use super::*;
use std::os::unix::fs::PermissionsExt;

const CALLER_BLOCK: &str = "block:99999999-9999-4999-8999-999999999999";
const CALLER_SESSION: &str = "session:cccccccc-cccc-4ccc-8ccc-cccccccccccc";

pub(super) struct Rex {
    pub(super) e: Env,
    pub(super) project: PathBuf,
    bin: PathBuf,
}

impl Rex {
    pub(super) fn new(nested: bool, worktree: bool) -> Self {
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
        let mut config: toml::Value = toml::from_str(
            r#"
schema = 2
[issues]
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
harness = "harnesses.pi-host"
[harnesses.pi-host]
command = "node"
args = []
tool_policy = { unrestricted = [] }
briefing = "send"
[launcher]
use = ["local-rex", "fallback"]
[launcher.profiles.local-rex]
driver = "rex"
server = "unix:///fixture/rex.sock"
send_delay = 1
[launcher.profiles.fallback]
start = ["sh", "-c", "touch \"$TRK_TEST_REX/fallback\"; exit 99"]
"#,
        )
        .unwrap();
        if worktree {
            config["workflows"]["work"]["workspace"] = "issue_worktree".into();
            config["workflows"]["work"]["deliverable"] = "branch".into();
            config.as_table_mut().unwrap().insert(
                "landings".into(),
                toml::Value::try_from(json!({"local": {"kind": "local_merge"}})).unwrap(),
            );
            config.as_table_mut().unwrap().insert(
                "bindings".into(),
                toml::Value::try_from(json!({"landing": {"workflows.work": "landings.local"}}))
                    .unwrap(),
            );
        }
        std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        let rex = Self { e, project, bin };
        rex.save_state(&json!({
            "calls": [], "sessions": [], "windows": [], "blocks": [],
            "requests": [], "closed_blocks": [],
            "session_targets": [{
                "kind": "session", "session_id": CALLER_SESSION, "label": "Worker destination"
            }],
            "caller_target": {
                "kind": "block", "block_id": CALLER_BLOCK, "session_id": CALLER_SESSION,
                "window_id": "window:dddddddd-dddd-4ddd-8ddd-dddddddddddd",
                "label": "Invoking terminal"
            }
        }));
        rex
    }

    fn native(nested: bool, worktree: bool, send_briefing: bool) -> Self {
        Self::native_harness(nested, worktree, send_briefing, "omp")
    }

    fn native_harness(nested: bool, worktree: bool, send_briefing: bool, harness: &str) -> Self {
        let rex = Self::new(nested, worktree);
        let binary = if harness == "claude-code" {
            "claude"
        } else {
            harness
        };
        let script = rex.bin.join(binary);
        std::fs::write(
            &script,
            r"#!/usr/bin/env python3
import json
import os
from pathlib import Path
import signal
import sys
root = Path(__file__).resolve().parent.parent
args = sys.argv[1:]
session = Path(os.environ['TRK_NATIVE_SESSION'])
capture = {
    'argv': args,
    'cwd': os.getcwd(),
    'env': {key: os.environ.get(key) for key in [
        'TRK_HOME', 'TRK_ACTOR', 'TRK_RUN_ID', 'OMP_SENTINEL']},
    'instructions': (session / 'instructions.md').read_text(),
    'file': (session / 'native.txt').read_text(),
    'adapter_files': {str(path.relative_to(session)): path.read_text()
                      for path in [session / 'trk/.mcp.json', session / 'trk-mcp.js',
                                   session / 'mcp.json'] if path.exists()},
}
with (root / 'executions').open('a') as output:
    output.write(Path(__file__).name + '\n')
temporary = root / 'native.tmp'
temporary.write_text(json.dumps(capture))
temporary.replace(root / 'native.json')
while True:
    signal.pause()
",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = rex.project.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let adapters: toml::Value =
            toml::from_str(include_str!("../../../../bundles/standard/compute.toml")).unwrap();
        let mut profile = adapters["harnesses"][harness].clone();
        let args = profile["args"].as_array_mut().unwrap();
        if send_briefing {
            args.retain(|arg| arg.as_str() != Some("{{ briefing }}"));
        }
        let position = args
            .iter()
            .position(|arg| matches!(arg.as_str(), Some("--" | "{{ briefing }}")))
            .unwrap_or(args.len());
        let extra = vec![
            "--fixture-file",
            "{{ session_dir }}/native.txt",
            "--label",
            "literal ' \" $HOME ; 雪 {name}",
        ];
        args.splice(position..position, extra.into_iter().map(toml::Value::from));
        profile["command"] = script.to_string_lossy().into_owned().into();
        profile.as_table_mut().unwrap().insert(
            "env".into(),
            toml::Value::try_from(json!({
                "OMP_SENTINEL": "env ' \" $HOME ; 雪 {name}",
                "TRK_NATIVE_SESSION": "{{ session_dir }}",
                "_TRK_SERVER_CONTINUATION": "fixture-local-continuation",
                "_TRK_SERVER_STOP_ANCESTRY": "fixture-stop-ancestry"
            }))
            .unwrap(),
        );
        profile
            .as_table_mut()
            .unwrap()
            .entry("files")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .unwrap()
            .insert(
                "{{ session_dir }}/native.txt".into(),
                "private native file {{ model }}".into(),
            );
        profile.as_table_mut().unwrap().insert(
            "briefing".into(),
            if send_briefing { "send" } else { "arg" }.into(),
        );
        profile["models"] = toml::Value::try_from(json!({"fixture-model": ["high"]})).unwrap();
        let compute = config["compute"]["profiles"]["normal"]
            .as_table_mut()
            .unwrap();
        compute.insert("harness".into(), format!("harnesses.{harness}").into());
        compute.insert("model".into(), "fixture-model".into());
        compute.insert("reasoning".into(), "high".into());
        config["harnesses"]
            .as_table_mut()
            .unwrap()
            .insert(harness.into(), profile);
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
        rex
    }

    fn native_capture(&self) -> Value {
        let path = self.e.dir.path().join("native.json");
        check_wait_until("native harness execution", || path.exists());
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
    }

    fn terminal_inputs(&self) -> Vec<Value> {
        self.state()["terminal_inputs"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    fn actor_ok(&self, actor: &str, args: &[&str]) -> Value {
        let mut command = self.cmd();
        command.env("TRK_ACTOR", actor);
        resume::success(command.into(), args)
    }

    fn assert_native_unfenced(&self, run: &str) {
        self.store()
            .read(None, |c| {
                assert!(c.omp_binding(run)?.is_none());
                assert!(!c.host_managed(run)?);
                Ok(())
            })
            .unwrap();
    }

    pub(super) fn cmd(&self) -> StdCommand {
        let mut command = self.e.std_cmd();
        command
            .current_dir(&self.project)
            .env("TRK_HOME", self.project.join(".trk"))
            .env_remove("TRK_NOW")
            .env("REX_BLOCK", CALLER_BLOCK)
            .env_remove("REX_CLIENT")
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

    pub(super) fn ok(&self, args: &[&str]) -> Value {
        let (success, value) = self.response(args);
        assert!(success, "{args:?}: {value:#}");
        value["data"].clone()
    }

    pub(super) fn issue(&self) -> String {
        self.ok(&["create", "--repo", ".", "Same title", "--type", "research"])["id"]
            .as_str()
            .unwrap()
            .into()
    }

    pub(super) fn mode(&self, mode: &str) {
        std::fs::write(self.e.dir.path().join("mode"), mode).unwrap();
    }

    pub(super) fn state(&self) -> Value {
        std::fs::read(self.e.dir.path().join("state"))
            .ok().map_or_else(|| json!({"calls": [], "sessions": [], "windows": [], "blocks": [], "requests": [], "closed_blocks": []}), |bytes| serde_json::from_slice(&bytes).unwrap())
    }

    fn executions(&self) -> Vec<String> {
        std::fs::read_to_string(self.e.dir.path().join("executions"))
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub(super) fn worker(&self) {
        self.configure_fixed_worker();
        self.ok(&["worker", "destination", "research", "--rebind"]);
    }

    fn worker_destination(&self) -> Value {
        let destination = self
            .store()
            .read(None, |c| c.worker_rex_destination("research"))
            .unwrap();
        serde_json::to_value(destination).unwrap()
    }

    fn configure_fixed_worker(&self) {
        let mut config = std::fs::OpenOptions::new()
            .append(true)
            .open(self.project.join(".trk/config.toml"))
            .unwrap();
        writeln!(
            config,
            "\n[workers.research]\nquery = 'type=research'\nslots = 1\nrex_routing = 'fixed'"
        )
        .unwrap();
    }

    fn save_state(&self, state: &Value) {
        let root = self.e.dir.path();
        let pending = root.join("state.rust.tmp");
        std::fs::write(&pending, serde_json::to_vec(state).unwrap()).unwrap();
        std::fs::rename(pending, root.join("state")).unwrap();
    }

    fn update_state(&self, update: impl FnOnce(&mut Value)) {
        // Share rex_server.py's writer lock across the whole read-modify-write
        // so a concurrent dashboard probe cannot undo this update or lose a call.
        let lock = std::fs::File::options()
            .create(true)
            .append(true)
            .open(self.e.dir.path().join("lock"))
            .unwrap();
        lock.lock().unwrap();
        let mut state = self.state();
        update(&mut state);
        self.save_state(&state);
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

    pub(super) fn history(&self, id: &str) -> Value {
        self.ok(&["show", id, "--with", "claims,runs,notes,events"])
    }

    pub(super) fn store(&self) -> trk_core::Store {
        trk_core::Store::open(
            &self.project.join(".trk/trk.db"),
            trk_core::StoreOpts::default(),
        )
        .unwrap()
    }

    pub(super) fn launch_claim(&self, worker: bool, phase: &str) -> String {
        // Historical lifecycle tests begin at the persisted Rex boundary,
        // without reviving the removed embedded host.
        let id = self.issue();
        let actor = format!("agent:pi-host:{}", uuid::Uuid::new_v4());
        std::fs::create_dir_all(
            self.project
                .join(".trk/sessions")
                .join(actor.rsplit(':').next().unwrap()),
        )
        .unwrap();
        let session = "session:aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let window = format!("window:{}", uuid::Uuid::new_v4());
        let block = format!("block:{}", uuid::Uuid::new_v4());
        let cwd = self.project.canonicalize().unwrap();
        self.store()
            .write(&actor, false, |c| {
                let opts = trk_core::ops::ClaimOpts {
                    launcher: Some("local-rex".into()),
                    host: Some(local_host()),
                    ..Default::default()
                };
                let claim = if worker {
                    c.reserve_worker("research", 1, &id, opts)?;
                    c.active_claim(&id)?.unwrap()
                } else {
                    c.claim(&id, opts)?
                };
                let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
                c.run_phase(&run.id, "launching")?;
                if worker {
                    let attempt = c.worker_attempts("research")?.remove(0);
                    c.worker_phase(&attempt.id, "launching")?;
                }
                let target = trk_core::rex::RexTarget {
                    endpoint: "unix:///fixture/rex.sock".into(),
                    host_id: "11111111-1111-4111-8111-111111111111".into(),
                    instance_id: "22222222-2222-4222-8222-222222222222".into(),
                    session_id: session.into(),
                };
                c.rex_prepare(&run.id, &target, cwd.to_str().unwrap())?;
                if phase != "unidentified" {
                    c.rex_record_reply(&run.id, &window, &block)?;
                    if phase == "pending" {
                        c.bind_terminal(&id, &block)?;
                    } else {
                        c.rex_register(&run.id, &block)?;
                        if phase == "started" {
                            c.rex_started(&run.id)?;
                        }
                    }
                }
                Ok(())
            })
            .unwrap();
        let mut state = self.state();
        if state["sessions"].as_array().unwrap().is_empty() {
            state["sessions"] = json!([{"id": session, "payload": {"label": "Project"}}]);
        }
        state["windows"].as_array_mut().unwrap().push(json!({
            "block_id": block, "reply": {"window_id": window},
            "payload": {"session_id": session, "label": "Same title"}
        }));
        state["blocks"].as_array_mut().unwrap().push(json!({
            "kind": "block", "block_id": block, "session_id": session,
            "window_id": window, "label": "Same title"
        }));
        self.save_state(&state);
        id
    }

    fn historical_message(&self, run: &str, actor: &str) -> Vec<Value> {
        let store = self.store();
        store
            .conn()
            .execute(
                "INSERT INTO run_inbox
                 (message_id,run_id,generation,source,actor,text,state,created_at)
                 VALUES (?1,?2,1,'trk-send',?3,'Historical pending input','staged',?4)",
                rusqlite::params![
                    uuid::Uuid::new_v4().to_string(),
                    run,
                    actor,
                    "2026-01-01T00:00:00Z"
                ],
            )
            .unwrap();
        store.read(None, |c| c.inbox_messages(run)).unwrap()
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
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .unwrap()
            .insert("gc_grace".into(), "0".into());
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
fn rex_historical_attach_follows_the_pinned_block_after_move_and_rename() {
    let rex = Rex::new(false, false);
    let id = rex.launch_claim(false, "started");
    let initial = rex.history(&id);
    let run_id = initial["runs"][0]["id"].as_str().unwrap();
    let block = initial["runs"][0]["rex"]["block_id"].as_str().unwrap();
    rex.close_claim(&id);
    let before = rex.history(&id);
    let (_, survivors) = rex.move_with_user_blocks();
    let mut state = rex.state();
    state["focused_block"] = survivors[1]["block_id"].clone();
    rex.save_state(&state);
    let blocks = state["blocks"].clone();

    let runs = rex.ok(&["runs", &id]);
    assert_eq!(runs[0]["id"], run_id);
    assert_eq!(runs[0]["terminal_presence"], true);
    assert_ne!(runs[0]["harness_ready"], true);
    assert_eq!(runs[0]["claim_authority"], "none");
    let result = rex.ok(&["attach", &id, "--run", run_id]);
    assert_eq!(result["run_id"], run_id);
    assert_eq!(result["terminal"], block);
    let state = rex.state();
    assert_eq!(state["focused_block"], block);
    assert_eq!(state["selected_session"], state["blocks"][0]["session_id"]);
    assert_eq!(state["selected_window"], state["blocks"][0]["window_id"]);
    assert_eq!(state["blocks"], blocks);
    assert!(state["calls"].as_array().unwrap().iter().any(|call| {
        call.as_array()
            .unwrap()
            .windows(2)
            .any(|args| args[0] == "focus" && args[1] == block)
    }));
    assert_eq!(rex.history(&id), before);
    assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
}

#[test]
fn rex_attach_selects_claimed_and_waiting_sessions_and_preserves_errors() {
    for waiting in [false, true] {
        let rex = Rex::new(false, false);
        let id = rex.launch_claim(false, "started");
        if waiting {
            let actor = rex.history(&id)["runs"][0]["actor"]
                .as_str()
                .unwrap()
                .to_owned();
            rex.store()
                .write(&actor, false, |c| {
                    c.wait(
                        &id,
                        trk_core::ops::WaitOpts {
                            reason: Some("isolated waiting attach".into()),
                            ..Default::default()
                        },
                    )
                })
                .unwrap();
        }
        let before = rex.history(&id);
        rex.ok(&["attach", &id]);
        let state = rex.state();
        assert_eq!(state["selected_session"], state["blocks"][0]["session_id"]);
        assert_eq!(state["selected_window"], state["blocks"][0]["window_id"]);
        for (mode, reason) in [
            ("remote-control-disabled", "Remote Control is disabled"),
            ("no-client", "no connected Rex app"),
            ("multiple-clients", "multiple Rex apps"),
        ] {
            rex.mode(mode);
            let (ok, response) = rex.response(&["attach", &id]);
            assert!(
                !ok && response["error"].to_string().contains(reason),
                "{response}"
            );
        }
        assert_eq!(rex.history(&id), before);
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
    }
}

#[test]
fn rex_attach_honors_explicit_client_without_leaking_context_into_resolution() {
    let rex = Rex::new(false, false);
    let id = rex.launch_claim(false, "started");
    let output = rex
        .cmd()
        .env("REX_CLIENT", "chosen-app")
        .env("REX_BLOCK", "unrelated-pane")
        .args(["attach", &id, "--json"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let state = rex.state();
    let calls = state["calls"].as_array().unwrap();
    let select = calls
        .iter()
        .find(|call| {
            call.as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "session.select")
        })
        .unwrap();
    assert!(
        select
            .as_array()
            .unwrap()
            .windows(2)
            .any(|pair| pair[0] == "--client" && pair[1] == "chosen-app")
    );
}

#[test]
fn rex_attach_targets_only_the_identifiable_invoking_app() {
    for scenario in [
        "owner",
        "explicit",
        "shared",
        "no-context",
        "stale-owner",
        "lost-viewer",
        "ownerless",
        "unavailable-size",
    ] {
        let rex = Rex::new(false, false);
        let id = rex.launch_claim(false, "started");
        let before = rex.history(&id);
        let caller = "block:88888888-8888-4888-8888-888888888888";
        let mut state = rex.state();
        state["clients"] = json!([
            {"client_id": "desktop", "info": {"kind": "app", "label": "Desktop"}},
            {"client_id": "phone", "info": {"kind": "app", "label": "Phone"},
             "connection_state": if scenario == "lost-viewer" { "lost" } else { "connected" }}
        ]);
        state["caller_block"] = caller.into();
        state["caller_size"] = json!({
            "owner": if scenario == "stale-owner" { "disconnected-app" } else { "desktop" },
            "desired": if scenario == "shared" || scenario == "lost-viewer" {
                json!([{"client_id": "desktop"}, {"client_id": "phone"}])
            } else {
                json!([{"client_id": "desktop"}])
            }
        });
        if scenario == "ownerless" {
            state["caller_size"]["owner"] = Value::Null;
        }
        if scenario == "unavailable-size" {
            state["caller_size"] = Value::Null;
        }
        let untouched =
            json!({"session": "other-session", "window": "other-tab", "block": "other-pane"});
        state["client_selections"] = json!({"phone": untouched});
        rex.save_state(&state);
        rex.mode("multiple-clients");
        let mut command = rex.cmd();
        if scenario == "no-context" {
            command.env_remove("REX_BLOCK");
        } else {
            command.env("REX_BLOCK", caller);
        }
        if scenario == "explicit" {
            command.env("REX_CLIENT", "phone");
        }
        let output = command.args(["attach", &id, "--json"]).output().unwrap();
        if [
            "shared",
            "no-context",
            "stale-owner",
            "ownerless",
            "unavailable-size",
        ]
        .contains(&scenario)
        {
            assert!(!output.status.success(), "{scenario}");
            assert!(String::from_utf8_lossy(&output.stdout).contains("set REX_CLIENT"));
            let after = rex.state();
            assert_eq!(
                after["client_selections"], state["client_selections"],
                "{scenario}"
            );
            assert!(after.get("focused_block").is_none(), "{scenario}");
        } else {
            assert!(output.status.success(), "{scenario}: {output:?}");
            let after = rex.state();
            let selected = if scenario == "explicit" {
                "phone"
            } else {
                "desktop"
            };
            let target = &state["blocks"][0];
            assert_eq!(
                after["client_selections"][selected],
                json!({
                    "session": target["session_id"], "window": target["window_id"],
                    "block": target["block_id"]
                }),
                "{scenario}"
            );
            if selected == "desktop" {
                assert_eq!(after["client_selections"]["phone"], untouched, "{scenario}");
            } else {
                assert!(after["client_selections"].get("desktop").is_none());
            }
        }
        assert_eq!(rex.history(&id), before, "{scenario}");
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
    }
}

#[test]
fn rex_program_status_never_confers_harness_readiness_or_mutates_tracker_state() {
    let rex = Rex::new(false, false);
    let id = rex.launch_claim(false, "registered");
    let history = rex.history(&id);
    let run = &history["runs"][0];
    let run_id = run["id"].as_str().unwrap();
    let actor = run["actor"].as_str().unwrap();
    let inbox = rex.historical_message(run_id, actor);
    rex.store()
        .write(actor, false, |c| c.rex_started(run_id))
        .unwrap();
    let before = rex.history(&id);
    for status in ["done", "error", "blocked"] {
        let mut state = rex.state();
        state["blocks"][0]["program_status"] = status.into();
        state["blocks"][0]["status"] = status.into();
        rex.save_state(&state);

        let runs = rex.ok(&["runs", &id]);
        assert_eq!(runs[0]["terminal_presence"], true, "{status}: {runs}");
        assert_ne!(runs[0]["harness_ready"], true, "{status}: {runs}");
        assert_eq!(runs[0]["claim_authority"], "claimed", "{status}: {runs}");
        assert_eq!(runs[0]["delivery"]["inbox"], json!(inbox));
        let sessions = rex.ok(&["sessions"]);
        let session = sessions
            .as_array()
            .unwrap()
            .iter()
            .find(|session| session["issue"] == id)
            .unwrap();
        assert_eq!(session["terminal_presence"], true, "{status}: {session}");
        assert_ne!(session["harness_ready"], true, "{status}: {session}");
        assert_eq!(session["claim_authority"], "claimed", "{status}: {session}");
        rex.ok(&["dashboard"]);
        let attached = rex.ok(&["attach", &id, "--run", run_id]);
        assert_eq!(attached["run_id"], run_id);
        assert_eq!(rex.history(&id), before, "{status}");
        assert_eq!(
            rex.store()
                .read(None, |c| c.inbox_messages(run_id))
                .unwrap(),
            inbox,
            "{status}"
        );
    }
    assert_eq!(
        rex.requests("session.new_window"),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
}

#[test]
fn rex_root_activity_refreshes_without_changing_readiness_authority_or_history() {
    let rex = Rex::native(false, false, false);
    let id = rex.issue();
    rex.ok(&["run", &id]);
    let before = rex.history(&id);
    let inputs = rex.terminal_inputs();
    for (report, expected) in [
        (
            json!({"records": [{"app": "omp", "state": "working"}]}),
            Some("working"),
        ),
        (
            json!({"records": [{"app": "omp", "state": "idle"}]}),
            Some("idle"),
        ),
        (
            json!({"records": [{"app": "omp", "state": "blocked"}]}),
            Some("blocked"),
        ),
        (
            json!({"records": [{"app": "omp", "state": "done"}]}),
            Some("done"),
        ),
        (
            json!({"records": [{"app": "omp", "state": "error"}]}),
            Some("error"),
        ),
        (json!({"records": []}), None),
        (
            json!({"records": [{"app": "omp", "state": "unknown"}]}),
            None,
        ),
        (json!({"records": [{"app": "omp", "state": "clear"}]}), None),
        (
            json!({"records": [{"app": "other", "state": "working"}]}),
            None,
        ),
        (
            json!({"records": [{"state": "working", "effective_app": "omp"}]}),
            None,
        ),
        (
            json!({"records": [{"id": "child", "app": "omp", "state": "working"}]}),
            None,
        ),
        (
            json!({"records": [{"id": null, "app": "omp", "state": "working"}]}),
            None,
        ),
        (
            json!({"records": [{"app": "omp", "state": "idle"}, {"id": "child", "app": "omp", "state": "working"}]}),
            Some("idle"),
        ),
        (
            json!({"records": [{"app": "omp", "state": "idle"}, {"app": "omp", "state": "working"}]}),
            None,
        ),
        (json!({"records": "invalid"}), None),
        (json!("invalid"), None),
    ] {
        rex.update_state(|state| state["blocks"][0]["program_status"] = report.clone());
        let runs = rex.ok(&["runs", &id]);
        assert_eq!(runs[0]["harness_activity"].as_str(), expected, "{report}");
        assert!(runs[0]["harness_ready"].is_null());
        assert_eq!(runs[0]["claim_authority"], "claimed");
        let dashboard = rex.ok(&["dashboard"]);
        let issue = dashboard["issues"]
            .as_array()
            .unwrap()
            .iter()
            .find(|issue| issue["id"] == id)
            .unwrap();
        assert_eq!(
            issue["session"]["diagnostics"]["harness_activity"].as_str(),
            expected,
            "{report}"
        );
    }
    rex.update_state(|state| state["unsupported_program_status"] = true.into());
    assert!(rex.ok(&["runs", &id])[0]["harness_activity"].is_null());
    assert_eq!(rex.history(&id), before);
    assert_eq!(rex.terminal_inputs(), inputs);
    let calls = rex.state()["calls"].as_array().unwrap().clone();
    let block = before["runs"][0]["rex"]["block_id"].as_str().unwrap();
    assert!(
        calls
            .iter()
            .filter(|call| call
                .as_array()
                .unwrap()
                .iter()
                .any(|arg| arg == "program_status"))
            .all(|call| call.as_array().unwrap().iter().any(|arg| arg == block))
    );
    let actor = before["runs"][0]["actor"].as_str().unwrap();
    rex.actor_ok(actor, &["release", &id]);
    rex.update_state(|state| {
        state["unsupported_program_status"] = false.into();
        state["blocks"][0]["program_status"] =
            json!({"records": [{"app": "omp", "state": "working"}]});
    });
    let historical = rex.ok(&["runs", &id]);
    assert!(!historical[0]["ended_at"].is_null(), "{historical}");
    assert!(historical[0]["harness_activity"].is_null(), "{historical}");
}

#[test]
fn rex_unreachable_endpoint_and_missing_resolve_rpc_report_unknown_without_losing_runs() {
    for mode in ["unavailable", "missing-resolve-rpc"] {
        let rex = Rex::new(false, false);
        let id = rex.launch_claim(false, "started");
        let before = rex.history(&id);
        let run_id = before["runs"][0]["id"].as_str().unwrap();
        assert_eq!(rex.ok(&["runs", &id])[0]["terminal_presence"], true);
        rex.mode(mode);

        let runs = rex.ok(&["runs", &id]);
        assert_eq!(runs.as_array().unwrap().len(), 1, "{mode}: {runs}");
        assert_eq!(runs[0]["id"], run_id);
        assert!(runs[0]["terminal_presence"].is_null(), "{mode}: {runs}");
        assert_eq!(runs[0]["claim_authority"], "claimed", "{mode}: {runs}");
        assert!(rex.ok(&["sessions"])[0]["terminal_presence"].is_null());
        let (success, response) = rex.response(&["attach", &id, "--run", run_id]);
        assert!(!success, "{mode}: {response}");
        assert_eq!(response["ok"], false);
        assert_eq!(rex.ok(&["reap"]), json!([]));
        assert_eq!(rex.history(&id), before, "{mode}");
        assert!(rex.state().get("focused_block").is_none());
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);

        rex.mode("");
        assert_eq!(rex.ok(&["runs", &id])[0]["terminal_presence"], true);
    }
}
#[test]
fn rex_pretty_presence_is_not_restoration_readiness_or_authority() {
    for (mode, presence) in [
        ("", "present"),
        ("missing-block", "absent"),
        ("unavailable", "unknown"),
    ] {
        let rex = Rex::new(false, false);
        let id = rex.launch_claim(false, "started");
        let before = rex.history(&id);
        if mode == "missing-block" {
            let mut state = rex.state();
            state["blocks"] = json!([]);
            rex.save_state(&state);
        } else {
            rex.mode(mode);
        }
        for args in [vec!["sessions"], vec!["runs", &id]] {
            let output = rex
                .cmd()
                .args(["--format", "pretty"])
                .args(&args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{mode}: {output:?}");
            let table = String::from_utf8(output.stdout).unwrap();
            let row = table
                .lines()
                .find(|line| line.contains(before["runs"][0]["id"].as_str().unwrap()))
                .unwrap();
            let words: Vec<_> = row.split_whitespace().collect();
            assert!(words.contains(&presence), "{mode}: {table}");
            assert!(words.contains(&"claimed"), "{mode}: {table}");
            assert!(row.contains("not ready"), "{mode}: {table}");
            assert!(
                !row.contains("restored") && !row.contains("disconnected"),
                "{mode}: {table}"
            );
        }
        assert_eq!(rex.history(&id), before);
    }
}

// Durable admission component checks complement native process acceptance.
#[test]
fn rex_core_concurrent_admissions_pin_each_run_without_using_titles() {
    let rex = Rex::new(false, false);
    let ids = [rex.issue(), rex.issue()];
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let threads: Vec<_> = ids
        .iter()
        .map(|id| {
            let id = id.clone();
            let database = rex.project.join(".trk/trk.db");
            let cwd = rex.project.canonicalize().unwrap();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let actor = format!("agent:omp:{}", uuid::Uuid::new_v4());
                let mut store =
                    trk_core::Store::open(&database, trk_core::StoreOpts::default()).unwrap();
                barrier.wait();
                store
                    .write(&actor, false, |c| {
                        let claim = c.claim(
                            &id,
                            trk_core::ops::ClaimOpts {
                                launcher: Some("local-rex".into()),
                                host: Some(local_host()),
                                ..Default::default()
                            },
                        )?;
                        let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
                        c.run_phase(&run.id, "launching")?;
                        let target = trk_core::rex::RexTarget {
                            endpoint: "unix:///fixture/rex.sock".into(),
                            host_id: "11111111-1111-4111-8111-111111111111".into(),
                            instance_id: "22222222-2222-4222-8222-222222222222".into(),
                            session_id: CALLER_SESSION.into(),
                        };
                        c.rex_prepare(&run.id, &target, cwd.to_str().unwrap())?;
                        let block = format!("block:{}", uuid::Uuid::new_v4());
                        c.rex_register(&run.id, &block)?;
                        Ok((run.id, target.session_id, block))
                    })
                    .unwrap()
            })
        })
        .collect();
    let results: Vec<_> = threads
        .into_iter()
        .map(|thread| thread.join().unwrap())
        .collect();
    assert_eq!(results[0].1, CALLER_SESSION);
    assert_eq!(results[1].1, CALLER_SESSION);
    assert_ne!(results[0].0, results[1].0);
    assert_ne!(results[0].2, results[1].2);
}

#[test]
fn rex_core_duplicate_bootstrap_refuses_same_and_replacement_blocks() {
    let rex = Rex::new(false, false);
    let id = rex.launch_claim(false, "registered");
    let before = rex.history(&id);
    let run = &before["runs"][0];
    for block in [
        run["rex"]["block_id"].as_str().unwrap().to_owned(),
        format!("block:{}", uuid::Uuid::new_v4()),
    ] {
        assert!(
            rex.store()
                .write(run["actor"].as_str().unwrap(), false, |c| c
                    .rex_register(run["id"].as_str().unwrap(), &block))
                .is_err()
        );
        assert_eq!(rex.history(&id), before);
    }
}

#[test]
fn rex_uncertain_admissions_preserve_claim_and_worker_capacity_after_expiry() {
    for worker in [false, true] {
        for phase in ["unidentified", "pending", "registered"] {
            let rex = Rex::new(false, false);
            if worker {
                rex.worker();
            }
            let id = rex.launch_claim(worker, phase);
            let before = rex.history(&id);
            let output = rex
                .cmd()
                .env("TRK_NOW", "2099-01-01T00:00:00Z")
                .args(["--json", "note", &id, "Do not duplicate uncertain launch"])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let after = rex.history(&id);
            assert_eq!(after["state"], "claimed");
            assert_eq!(after["claim"], before["claim"]);
            assert_eq!(after["runs"], before["runs"]);
            if worker {
                assert_eq!(
                    rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
                    1
                );
            }
            assert!(!rex.response(&["run", &id]).0);
            assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
        }
    }
}

#[test]
fn rex_removed_host_cannot_create_nested_worktrees_or_session_artifacts() {
    for nested in [false, true] {
        for worktree in [false, true] {
            let rex = Rex::new(nested, worktree);
            let id = rex.issue();
            let before = rex.history(&id);
            let (success, response) = rex.response(&["run", &id]);
            assert!(!success, "{response:#}");
            assert_eq!(response["error"]["code"], "not_permitted", "{response:#}");
            assert_eq!(rex.history(&id), before);
            assert!(!rex.project.join(".trk/worktrees").join(&id).exists());
            assert_eq!(
                rex.state()["windows"].as_array().unwrap().as_slice(),
                [] as [serde_json::Value; 0]
            );
        }
    }
}

#[test]
fn rex_unsupported_harnesses_are_refused_before_launch_or_lease_handoff() {
    for harness in ["pi-host", "opencode", "omp-wrapper"] {
        for worker in &[false, true] {
            let rex = Rex::native(false, false, false);
            let path = rex.project.join(".trk/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            config["compute"]["profiles"]["normal"]["harness"] =
                format!("harnesses.{harness}").into();
            let compute = config["compute"]["profiles"]["normal"]
                .as_table_mut()
                .unwrap();
            compute.remove("model");
            compute.remove("reasoning");
            let profile = config["harnesses"]["pi-host"].clone();
            config["harnesses"]
                .as_table_mut()
                .unwrap()
                .insert(harness.into(), profile);
            config["harnesses"][harness]["command"] = if harness == "omp-wrapper" {
                rex.bin.join("omp").to_string_lossy().into_owned()
            } else {
                "sh".into()
            }
            .into();
            std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
            if *worker {
                rex.worker();
            }
            let issue = rex.issue();
            let args = if *worker {
                vec!["worker", "tick", "research"]
            } else {
                vec!["run", &issue]
            };
            let (success, response) = rex.response(&args);
            assert!(!success, "{harness}: {response}");
            assert_eq!(response["error"]["code"], "not_permitted");
            assert_eq!(rex.executions(), [] as [String; 0]);
            assert_eq!(
                rex.state()["sessions"].as_array().unwrap().as_slice(),
                [] as [serde_json::Value; 0]
            );
            assert_eq!(
                rex.state()["windows"].as_array().unwrap().as_slice(),
                [] as [serde_json::Value; 0]
            );
            assert!(!rex.project.join(".trk/sessions").exists());
            let view = rex.history(&issue);
            assert_eq!(view["state"], "open");
            assert!(view["claim"].is_null());
            assert_eq!(view["runs"], json!([]));
            if *worker {
                assert_eq!(
                    rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
                    0
                );
            }
        }
    }
}

#[test]
fn rex_historical_pi_host_remains_readable_but_never_receives_terminal_delivery() {
    for replaced in [false, true] {
        for operation in ["send", "resume", "wake"] {
            let rex = Rex::native(false, false, false);
            let id = rex.launch_claim(false, "started");
            let gate = (operation == "wake").then(|| rex.e.gate_in(&rex.project, &id, "exit 1"));
            let initial = rex.history(&id);
            let run = initial["runs"][0]["id"].as_str().unwrap();
            let actor = initial["runs"][0]["actor"].as_str().unwrap();
            rex.historical_message(run, actor);
            rex.move_with_user_blocks();
            let path = rex.project.join(".trk/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let harnesses = "harnesses";
            if replaced {
                config[harnesses]["pi-host"] = config[harnesses]["omp"].clone();
                config["launcher"]["profiles"]["local-rex"]["server"] =
                    "unix:///different/rex.sock".into();
            } else {
                config[harnesses].as_table_mut().unwrap().remove("pi-host");
                config["launcher"]["use"] = toml::Value::Array(vec![]);
                let profiles = config["launcher"]["profiles"].as_table_mut().unwrap();
                profiles.remove("local-rex");
            }
            std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
            if operation == "resume" {
                rex.actor_ok(actor, &["wait", &id, "-r", "Historical human decision"]);
            }
            let before = rex.history(&id);
            let inbox = rex.store().read(None, |c| c.inbox_messages(run)).unwrap();
            assert_eq!(rex.ok(&["runs", &id])[0]["id"], run);
            if operation == "wake" {
                // Historical embedded-host runs have no admissible native gate
                // policy. Rejection must retain their claim, not redirect input.
                let output = rex
                    .cmd()
                    .env("TRK_ACTOR", actor)
                    .args([
                        "--json",
                        "wait",
                        &id,
                        "--gate",
                        gate.as_deref().unwrap(),
                        "--reason",
                        "repair",
                    ])
                    .output()
                    .unwrap();
                assert!(!output.status.success(), "{output:?}");
                let response: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(response["error"]["code"], "invalid_field", "{response:#}");
                assert_eq!(rex.history(&id), before);
                assert_eq!(rex.ok(&["queue", "run", "--no-gc"])["results"], json!([]));
            } else {
                let args = if operation == "send" {
                    vec!["send", &id, "Do not redirect historical input"]
                } else {
                    vec!["resume", &id, "--message", "Do not revive the removed host"]
                };
                let (success, response) = rex.response(&args);
                assert!(!success, "{operation}: {response:#}");
                assert_eq!(response["error"]["code"], "not_permitted", "{response:#}");
                assert_eq!(rex.history(&id), before);
            }
            assert_eq!(
                rex.store().read(None, |c| c.inbox_messages(run)).unwrap(),
                inbox
            );
            assert_eq!(rex.terminal_inputs(), [] as [serde_json::Value; 0]);
            assert_eq!(rex.executions(), [] as [String; 0]);
            assert_eq!(
                rex.requests("session.new_window"),
                [] as [serde_json::Value; 0]
            );
            assert_eq!(rex.ok(&["runs", &id])[0]["id"], run);
            assert_eq!(rex.history(&id)["runs"][0]["id"], run);
        }
    }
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
        let rex = Rex::new(false, false);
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
        let rex = Rex::new(false, false);
        rex.automatic_gc();
        let id = rex.launch_claim(false, "started");
        rex.close_claim(&id);
        rex.move_with_user_blocks();
        let shown = rex.history(&id);
        let blocks = rex.state()["blocks"].clone();
        let database = rex.project.join(".trk/trk.db");
        if !automatic {
            let output = rex
                .cmd()
                .args(["--format", "pretty", "gc", &id, "--dry-run"])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(
                text.contains("terminal: removed — would remove Rex block "),
                "{text}"
            );
            assert!(!text.contains("  session:"), "{text}");
        }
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
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
    }
}

#[test]
fn rex_manual_and_queued_gc_exclude_active_waiting_and_reopened_issues() {
    for automatic in [false, true] {
        let rex = Rex::new(false, false);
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
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
    }
}

#[test]
fn rex_gc_protects_the_caller_and_other_active_or_waiting_claims() {
    for protection in ["caller", "active", "waiting"] {
        let rex = Rex::new(false, false);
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
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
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
            let rex = Rex::new(false, false);
            rex.automatic_gc();
            let id = rex.launch_claim(false, "started");
            let claim = rex.history(&id)["claim"].clone();
            let blocks = rex.state()["blocks"].clone();
            assert_eq!(rex.ok(&["sessions"])[0]["session_alive"], true);
            rex.mode(mode);

            let sessions = rex.ok(&["sessions"]);
            let session = sessions
                .as_array()
                .unwrap()
                .iter()
                .find(|session| session["issue"] == id)
                .unwrap();
            let presence = if mode == "server-restart" {
                json!(true)
            } else {
                Value::Null
            };
            assert_eq!(session["session_alive"], presence, "{mode}: {sessions:#}");
            assert_eq!(
                session["terminal_presence"], presence,
                "{mode}: {sessions:#}"
            );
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
    for removed in [false, true] {
        let rex = Rex::new(false, false);
        let id = rex.launch_claim(false, "started");
        rex.close_claim(&id);
        let block = rex.history(&id)["runs"][0]["rex"]["block_id"].clone();
        let path = rex.project.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config["launcher"]["use"] = toml::Value::Array(vec![]);
        let profiles = config["launcher"]["profiles"].as_table_mut().unwrap();
        if removed {
            profiles.remove("local-rex");
        } else {
            profiles.get_mut("local-rex").unwrap()["server"] = "unix:///different/rex.sock".into();
        }
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();

        let data = rex.collect(&id, false, false);
        assert_eq!(rex_gc_issue(&data, &id)["session"]["status"], "removed");
        assert_eq!(
            rex.state()["blocks"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(rex.requests("block.close")[0]["block_id"], block);
    }
}

#[test]
fn rex_reap_releases_known_missing_started_workers_but_retains_pending_reservations() {
    for phase in ["pending", "registered", "started"] {
        let rex = Rex::new(false, false);
        rex.worker();
        let id = rex.launch_claim(true, phase);
        rex.issue();
        let shown = rex.history(&id);
        let occupied = rex.ok(&["worker", "status", "research"]);
        assert_eq!(occupied["occupied"], 1);
        let mut state = rex.state();
        state["blocks"] = json!([]);
        rex.save_state(&state);

        let reaped = rex.ok(&["reap"]);
        let after = rex.history(&id);
        let preview = rex.ok(&["worker", "tick", "research", "--dry-run"]);
        let worker = rex.ok(&["worker", "status", "research"]);
        assert_eq!(preview["occupied"], worker["occupied"]);
        if phase == "started" {
            assert_eq!(reaped.as_array().unwrap().len(), 1, "{reaped:#}");
            assert_eq!(after["state"], "open");
            assert!(after["claim"].is_null());
            assert_eq!(worker["occupied"], 0);
        } else {
            assert_eq!(reaped, json!([]));
            assert_eq!(after, shown);
            assert_eq!(worker["occupied"], 1);
            assert!(preview["attempts"][0]["diagnostics"]["terminal_presence"].is_null());
            // Ownership is durable; reachability is a fresh observation.
            let ownership = |attempts: &Value| {
                attempts
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|attempt| {
                        let mut fields = attempt.as_object().unwrap().clone();
                        fields.remove("diagnostic");
                        fields.remove("diagnostics");
                        fields
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(
                ownership(&worker["attempts"]),
                ownership(&occupied["attempts"])
            );
            assert_eq!(
                occupied["attempts"][0]["diagnostics"]["terminal_presence"],
                true
            );
            assert_eq!(
                worker["attempts"][0]["diagnostics"]["terminal_presence"],
                false
            );
            assert_ne!(worker["attempts"][0]["diagnostics"]["harness_ready"], true);
            let tick = rex.ok(&["worker", "tick", "research"]);
            assert_eq!(tick["occupied"], 1);
            assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
        }
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
        assert_eq!(rex.executions(), [] as [String; 0]);
    }
}

#[test]
fn rex_queued_gc_waits_for_closure_grace_before_closing_the_owned_block() {
    let rex = Rex::new(false, false);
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
            assert_eq!(
                rex.state()["blocks"].as_array().unwrap().as_slice(),
                [] as [serde_json::Value; 0]
            );
            assert_eq!(rex.requests("block.close").len(), 1);
        } else {
            assert!(value["data"].get("gc").is_none(), "{value:#}");
            assert_eq!(rex.history(&id), before);
            assert_eq!(rex.state()["blocks"], blocks);
            assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
        }
    }
}

#[test]
fn rex_gc_retains_an_unidentified_launch_without_terminal_registration() {
    let rex = Rex::new(false, false);
    let id = rex.launch_claim(false, "unidentified");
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
    assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
}

impl Drop for Rex {
    fn drop(&mut self) {
        // Each fixture supervisor owns a new process group. Kill only groups
        // recorded by this fixture, including paused harnesses on assertion failure.
        if let Some(pids) = self.state()["pids"].as_array() {
            for pid in pids {
                if let Some(pid) = pid.as_i64() {
                    check_signal(-pid, "-KILL");
                }
            }
        }
    }
}

fn native_launch_contract(harness: &str) {
    for (nested, worktree) in [(false, false), (true, true), (false, true), (true, false)] {
        let rex = Rex::native_harness(nested, worktree, false, harness);
        let id = rex.issue();
        let launched = rex.ok(&["run", &id]);
        let capture = rex.native_capture();
        let session = Path::new(launched["session_dir"].as_str().unwrap());
        let history = rex.history(&id);
        let run = &history["runs"][0];
        let argv = capture["argv"].as_array().unwrap();
        let briefing = std::fs::read_to_string(session.join("briefing.md")).unwrap();
        let instructions = std::fs::read_to_string(session.join("instructions.md")).unwrap();
        assert_eq!(capture["instructions"], instructions);
        assert_eq!(argv.last(), Some(&json!(briefing)));
        assert!(
            argv.windows(2)
                .any(|pair| pair == [json!("--model"), json!("fixture-model")])
        );
        let reasoning = match harness {
            "claude-code" => [json!("--effort"), json!("high")],
            "codex" => [json!("-c"), json!("model_reasoning_effort=\"high\"")],
            _ => [json!("--thinking"), json!("high")],
        };
        assert!(argv.windows(2).any(|pair| pair == reasoning));
        assert_eq!(argv[argv.len() - 2], "--");
        let session = session.to_string_lossy();
        match harness {
            "omp" => {
                assert!(
                    argv.windows(2).any(
                        |pair| pair == [json!("--plugin-dir"), json!(format!("{session}/trk"))]
                    )
                );
                let mcp: Value = serde_json::from_str(
                    capture["adapter_files"]["trk/.mcp.json"].as_str().unwrap(),
                )
                .unwrap();
                assert!(mcp["mcpServers"].is_object());
            }
            "claude-code" => {
                assert!(
                    argv.windows(2).any(|pair| pair
                        == [json!("--mcp-config"), json!(format!("{session}/mcp.json"))])
                );
                assert!(
                    argv.windows(2)
                        .any(|pair| pair == [json!("--permission-mode"), json!("dontAsk")])
                );
            }
            "codex" => {
                assert!(
                    argv.windows(2).any(
                        |pair| pair == [json!("--add-dir"), capture["env"]["TRK_HOME"].clone()]
                    )
                );
            }
            "pi" => {
                assert!(
                    argv.windows(2).any(|pair| pair
                        == [json!("--extension"), json!(format!("{session}/trk-mcp.js"))])
                );
                assert!(
                    capture["adapter_files"]["trk-mcp.js"]
                        .as_str()
                        .unwrap()
                        .contains("export default function (pi)")
                );
            }
            _ => {}
        }
        assert!(argv.contains(&json!("literal ' \" $HOME ; 雪 {name}")));
        assert_eq!(capture["file"], "private native file fixture-model");
        assert_eq!(capture["env"]["OMP_SENTINEL"], "env ' \" $HOME ; 雪 {name}");
        assert_eq!(capture["env"]["TRK_ACTOR"], run["actor"]);
        assert!(
            run["actor"]
                .as_str()
                .unwrap()
                .starts_with(&format!("agent:{harness}:"))
        );
        assert_eq!(capture["env"]["TRK_RUN_ID"], run["id"]);
        assert_eq!(
            Path::new(capture["env"]["TRK_HOME"].as_str().unwrap())
                .canonicalize()
                .unwrap(),
            rex.project.join(".trk").canonicalize().unwrap()
        );
        assert_eq!(capture["cwd"], run["rex"]["cwd"]);
        if worktree {
            assert_eq!(run["branch"], format!("trk/{id}"));
            assert_ne!(capture["cwd"], json!(rex.project.canonicalize().unwrap()));
            assert_eq!(capture["cwd"], run["worktree"]);
        } else {
            assert_eq!(capture["cwd"], json!(rex.e.repo().canonicalize().unwrap()));
        }
        assert_eq!(history["state"], "claimed");
        assert_eq!(history["claim"]["terminal"], run["rex"]["block_id"]);
        let binary = if harness == "claude-code" {
            "claude"
        } else {
            harness
        };
        assert_eq!(rex.executions(), [binary]);
        assert_eq!(rex.terminal_inputs(), [] as [serde_json::Value; 0]);
        assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
        assert_eq!(
            rex.state()["windows"][0]["label"],
            format!("{id} · Same title")
        );
        assert_eq!(run["rex"]["session_id"], CALLER_SESSION);
        assert_eq!(
            rex.requests("session.new_window")[0]["session_id"],
            CALLER_SESSION
        );
        assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
        rex.assert_native_unfenced(run["id"].as_str().unwrap());
    }
}

fn native_delivery_contract(harness: &str) {
    for replaced in [false, true] {
        let rex = Rex::native_harness(false, false, false, harness);
        let id = rex.issue();
        let failure_gate = rex
            .e
            .gate_in(&rex.project, &id, "printf native-wake-evidence; exit 1");
        let pass_gate = rex.e.gate_in(&rex.project, &id, "exit 0");
        rex.ok(&["run", &id]);
        rex.native_capture();
        let original = rex.history(&id);
        let run = original["runs"][0]["id"].as_str().unwrap();
        let actor = original["claim"]["actor"].as_str().unwrap();
        let block = original["claim"]["terminal"].clone();
        let (session, survivors) = rex.move_with_user_blocks();
        let path = rex.project.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config["launcher"]["use"] = toml::Value::Array(vec![]);
        let profiles = config["launcher"]["profiles"].as_table_mut().unwrap();
        if replaced {
            profiles.get_mut("local-rex").unwrap()["server"] = "unix:///different/rex.sock".into();
        } else {
            profiles.remove("local-rex");
        }
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();

        let text = "Keep ' \" $HOME $(touch injected) ; 雪\n{name} --verbatim";
        rex.ok(&["send", &id, text]);
        rex.actor_ok(
            actor,
            &[
                "wait",
                &id,
                "--gate",
                &failure_gate,
                "--reason",
                "repair native session",
            ],
        );
        let waiting = rex.history(&id);
        assert_eq!(waiting["state"], "waiting");
        assert!(waiting["claim"].is_null());
        // Legacy terminal sends do not restore a waiting claim.
        rex.ok(&["send", &id, "A message while waiting"]);
        assert_eq!(rex.history(&id)["state"], "waiting");
        let wake = rex.ok(&["queue", "run", &id]);
        assert_eq!(wake["results"][0]["result"], "woken", "{wake:#}");
        let woken = rex.history(&id);
        assert_eq!(woken["claim"]["actor"], actor);
        assert_eq!(woken["claim"]["terminal"], block);
        assert_eq!(woken["wake_count"], 1);
        rex.actor_ok(
            actor,
            &[
                "wait",
                &id,
                "--gate",
                &pass_gate,
                "--on-pass",
                "wake",
                "-r",
                "Finish native verification after the condition passes",
            ],
        );
        let passed = rex.ok(&["queue", "run", &id]);
        assert_eq!(passed["results"][0]["result"], "pass_woken", "{passed:#}");
        let continued = rex.history(&id);
        assert_eq!(continued["claim"]["actor"], actor);
        assert_eq!(continued["claim"]["terminal"], block);
        assert_eq!(continued["wake_count"], 1);
        rex.actor_ok(
            actor,
            &["wait", &id, "-r", "Choose the native implementation"],
        );
        let message = format!("Continue with native {harness}");
        let resumed = rex.ok(&["resume", &id, "--message", &message]);
        assert_eq!(resumed["delivered"], true);
        assert_ne!(resumed["acknowledged"], true);
        assert_ne!(resumed["completed"], true);
        assert_eq!(rex.history(&id)["wake_count"], 1);
        let inputs = rex.terminal_inputs();
        assert_eq!(inputs.len(), 10, "{inputs:#?}");
        for pair in inputs.as_chunks::<2>().0 {
            assert_eq!(pair[0]["operation"], "paste");
            assert_eq!(pair[1]["operation"], "send-key");
            assert_eq!(pair[1]["key"], "enter");
            for input in pair {
                assert_eq!(input["session_id"], session);
                assert_eq!(input["block_id"], block);
            }
        }
        assert_eq!(
            inputs[0]["text"],
            format!(
                "[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\n{text}\n[/trk-delivery]"
            )
        );
        assert!(
            inputs[4]["text"]
                .as_str()
                .unwrap()
                .contains("native-wake-evidence")
        );
        assert!(
            inputs[6]["text"]
                .as_str()
                .unwrap()
                .contains("Finish native verification after the condition passes")
        );
        assert!(
            inputs[8]["text"]
                .as_str()
                .unwrap()
                .contains("source=human-resume")
        );
        assert!(inputs[8]["text"].as_str().unwrap().contains(&message));
        let binary = if harness == "claude-code" {
            "claude"
        } else {
            harness
        };
        assert_eq!(rex.executions(), [binary]);
        assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 2);
        assert!(
            survivors
                .iter()
                .all(|pane| rex.state()["blocks"].as_array().unwrap().contains(pane))
        );
        rex.assert_native_unfenced(run);
    }
}

#[test]
fn rex_native_harness_explicit_send_briefing_uses_terminal_delivery_instead_of_argv() {
    for harness in ["omp", "claude-code", "codex", "pi"] {
        let rex = Rex::native_harness(false, false, true, harness);
        let id = rex.issue();
        let launched = rex.ok(&["run", &id]);
        let capture = rex.native_capture();
        let briefing = std::fs::read_to_string(
            Path::new(launched["session_dir"].as_str().unwrap()).join("briefing.md"),
        )
        .unwrap();
        assert!(
            !capture["argv"]
                .as_array()
                .unwrap()
                .contains(&json!(briefing))
        );
        let inputs = rex.terminal_inputs();
        assert_eq!(inputs.len(), 2, "{launched:#}");
        assert_eq!(inputs[0]["operation"], "paste");
        assert_eq!(
            inputs[0]["text"],
            format!(
                "[trk-delivery source=briefing actor=\"human:alice@example.com\"]\n{briefing}\n[/trk-delivery]"
            )
        );
        assert_eq!(inputs[1]["key"], "enter");
        assert_eq!(rex.history(&id)["state"], "claimed");
    }
}
#[test]
fn rex_native_omp_waits_for_delayed_bootstrap_registration_before_acknowledging_launch() {
    let rex = Rex::native(false, false, false);
    let id = rex.issue();
    rex.mode("delayed-registration");
    let launched = rex.ok(&["run", &id]);
    let record = rex
        .store()
        .read(None, |c| c.rex_run(launched["run_id"].as_str().unwrap()))
        .unwrap()
        .unwrap();
    assert!(record.registered, "{launched:#}");
    assert_eq!(launched["terminal"], record.block_id.unwrap());
}

#[test]
fn rex_native_omp_follows_the_callers_current_session_on_every_launch() {
    let rex = Rex::native(false, false, false);
    rex.worker();
    let first = rex.issue();
    rex.ok(&["run", &first]);
    rex.native_capture();
    let first_run = rex.history(&first)["runs"][0].clone();
    assert_eq!(first_run["rex"]["session_id"], CALLER_SESSION);
    let moved_session = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    let mut state = rex.state();
    state["caller_target"]["session_id"] = moved_session.into();
    state["caller_target"]["window_id"] = "window:ffffffff-ffff-4fff-8fff-ffffffffffff".into();
    state["session_targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "kind": "session", "session_id": moved_session, "label": "Moved invoking pane"
        }));
    rex.save_state(&state);
    let second = rex.issue();
    rex.ok(&["run", &second]);
    let second_run = rex.history(&second)["runs"][0].clone();
    assert_eq!(second_run["rex"]["session_id"], moved_session);
    assert_eq!(rex.history(&first)["runs"][0]["rex"], first_run["rex"]);
    let windows = rex.requests("session.new_window");
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0]["session_id"], CALLER_SESSION);
    assert_eq!(windows[1]["session_id"], moved_session);
    assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 2);
    let resolutions = rex.requests("target.resolve");
    assert_eq!(
        resolutions
            .iter()
            .filter(|request| request["queries"] == json!([CALLER_BLOCK]))
            .count(),
        3
    );
    assert_eq!(rex.worker_destination()["session_id"], CALLER_SESSION);
    assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
}

#[test]
fn rex_native_omp_ignores_a_retained_stale_project_binding() {
    let rex = Rex::native(false, false, false);
    let old = rex.launch_claim(false, "started");
    let old_history = rex.history(&old);
    let owner = old_history["runs"][0]["id"].as_str().unwrap().to_owned();
    let store = rex.store();
    store
        .conn()
        .execute(
            "INSERT INTO rex_binding
             (id,endpoint,host_id,instance_id,owner_run,session_id)
             VALUES (1,?1,?2,?3,?4,?5)",
            rusqlite::params![
                "unix:///deleted/rex.sock",
                "33333333-3333-4333-8333-333333333333",
                "44444444-4444-4444-8444-444444444444",
                owner,
                "session:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
            ],
        )
        .unwrap();
    let id = rex.issue();
    rex.ok(&["run", &id]);
    rex.native_capture();
    let run = rex.history(&id)["runs"][0].clone();
    assert_eq!(run["rex"]["endpoint"], "unix:///fixture/rex.sock");
    assert_eq!(run["rex"]["session_id"], CALLER_SESSION);
    assert_eq!(rex.requests("session.new_window").len(), 1);
    assert_eq!(
        rex.requests("session.new_window")[0]["session_id"],
        CALLER_SESSION
    );
    assert_eq!(
        store
            .conn()
            .query_row("SELECT session_id FROM rex_binding WHERE id=1", [], |row| {
                row.get::<_, String>(0)
            })
            .unwrap(),
        "session:bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"
    );
    assert_eq!(rex.history(&old), old_history);
    assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
}

#[test]
fn rex_native_omp_missing_invalid_or_unresolved_caller_refuses_without_side_effects() {
    for scenario in [
        "missing",
        "empty",
        "short-id",
        "wrong-kind-id",
        "gone",
        "missing-resolve-rpc",
        "malformed-resolve",
        "ambiguous-resolve",
        "wrong-query",
        "wrong-kind",
        "wrong-block",
        "missing-session",
        "missing-window",
        "invalid-session",
        "invalid-window",
    ] {
        let rex = Rex::native(true, true, false);
        let id = rex.issue();
        let mut command = rex.cmd();
        match scenario {
            "missing" => {
                command.env_remove("REX_BLOCK");
            }
            "empty" => {
                command.env("REX_BLOCK", "");
            }
            "short-id" => {
                command.env("REX_BLOCK", "block:99999999");
            }
            "wrong-kind-id" => {
                command.env("REX_BLOCK", CALLER_SESSION);
            }
            "gone" => {
                let mut state = rex.state();
                state["caller_target"] = Value::Null;
                rex.save_state(&state);
            }
            mode => rex.mode(mode),
        }
        let output = command.args(["--json", "run", &id]).output().unwrap();
        assert!(!output.status.success(), "{scenario}: {output:?}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["ok"], false, "{scenario}: {response:#}");
        let history = rex.history(&id);
        assert_eq!(history["state"], "open", "{scenario}: {history:#}");
        assert!(history["claim"].is_null(), "{scenario}: {history:#}");
        assert_eq!(
            rex.state()["windows"].as_array().unwrap().as_slice(),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(
            rex.requests("session.new_window"),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
        assert!(!rex.e.dir.path().join("fallback").exists(), "{scenario}");
        assert_eq!(rex.executions(), [] as [String; 0]);
        assert_eq!(rex.terminal_inputs(), [] as [serde_json::Value; 0]);
    }
}

#[test]
fn rex_native_omp_unavailable_endpoint_refuses_without_claim_or_fallback() {
    let rex = Rex::native(true, true, false);
    let id = rex.issue();
    rex.mode("unavailable");
    let (success, response) = rex.response(&["run", &id]);
    assert!(!success, "{response:#}");
    let history = rex.history(&id);
    assert_eq!(history["state"], "open");
    assert!(history["claim"].is_null());
    assert!(!rex.e.dir.path().join("fallback").exists());
    assert_eq!(rex.executions(), [] as [String; 0]);
    assert_eq!(
        rex.state()["sessions"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(
        rex.state()["windows"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn rex_native_omp_uncertain_creation_retains_ownership_and_never_retries_creation() {
    for worker in [false, true] {
        for mode in ["lost-before-registration", "missing-target"] {
            let rex = Rex::native(false, false, false);
            if worker {
                rex.worker();
            }
            let id = rex.issue();
            rex.mode(mode);
            let args = if worker {
                vec!["worker", "tick", "research"]
            } else {
                vec!["run", &id]
            };
            let (success, response) = rex.response(&args);
            assert!(!success, "{mode}: {response:#}");
            let before = rex.history(&id);
            assert_eq!(before["state"], "claimed", "{mode}: {before:#}");
            assert_eq!(before["runs"].as_array().unwrap().len(), 1);
            rex.mode("");
            assert!(!rex.response(&["run", &id]).0);
            assert!(
                !rex.response(&["send", &id, "Do not send to an unregistered consumer"])
                    .0
            );
            assert_eq!(rex.terminal_inputs(), [] as [serde_json::Value; 0]);
            let mut command = rex.cmd();
            command.env("TRK_NOW", "2099-01-01T00:00:00Z");
            resume::success(
                command.into(),
                &["note", &id, "Inspect the unresolved launch before retrying"],
            );
            assert_eq!(rex.history(&id)["claim"], before["claim"]);
            if worker {
                assert_eq!(rex.ok(&["worker", "tick", "research"])["occupied"], 1);
            }
            assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
            assert_eq!(rex.requests("session.new_window").len(), 1);
            assert_eq!(
                rex.state()["windows"].as_array().unwrap().len(),
                usize::from(mode == "lost-before-registration")
            );
            assert_eq!(rex.executions(), [] as [String; 0]);
        }
    }
}

#[test]
fn rex_native_omp_uncertain_input_is_not_replayed_and_failed_resume_reopens() {
    for mode in ["lost-paste", "lost-send-key"] {
        let rex = Rex::native(false, false, false);
        let id = rex.issue();
        rex.ok(&["run", &id]);
        rex.native_capture();
        let history = rex.history(&id);
        let actor = history["claim"]["actor"].as_str().unwrap();
        rex.mode(mode);
        assert!(
            !rex.response(&["send", &id, "Do not replay uncertain input"])
                .0
        );
        let per_attempt = if mode == "lost-paste" { 1 } else { 2 };
        assert_eq!(rex.terminal_inputs().len(), per_attempt);
        assert_eq!(rex.history(&id)["claim"], history["claim"]);
        rex.actor_ok(actor, &["wait", &id, "-r", "Human decision"]);
        let (success, response) = rex.response(&["resume", &id, "--message", "Continue once"]);
        assert!(!success, "{response:#}");
        assert_eq!(rex.terminal_inputs().len(), 2 * per_attempt);
        let after = rex.history(&id);
        assert_eq!(after["state"], "open");
        assert!(after["claim"].is_null());
        assert_eq!(rex.executions(), ["omp"]);
        assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn rex_native_omp_gc_removes_only_its_owned_moved_pane() {
    for automatic in [false, true] {
        let rex = Rex::native(false, false, false);
        rex.automatic_gc();
        let id = rex.issue();
        rex.ok(&["run", &id]);
        rex.native_capture();
        let (session, survivors) = rex.move_with_user_blocks();
        rex.close_claim(&id);
        let before = rex.history(&id);
        let block = before["runs"][0]["rex"]["block_id"].clone();
        // Closure ends the claim, not the running native supervisor.
        let live = rex.collect(&id, automatic, false);
        assert_eq!(
            rex_gc_issue(&live, &id)["session"]["status"],
            "skipped",
            "{live}"
        );
        assert_eq!(rex.requests("block.close"), [] as [serde_json::Value; 0]);
        let group = rex.state()["pids"][0].as_i64().unwrap();
        assert!(check_signal(-group, "-TERM"));
        check_wait_until("fixture supervisor exit", || !check_group_alive(group));
        let data = rex.collect(&id, automatic, false);
        assert_eq!(
            rex_gc_issue(&data, &id)["session"]["status"],
            "removed",
            "{data}"
        );
        assert_eq!(rex.state()["blocks"], json!(survivors));
        assert_eq!(
            rex.requests("block.close"),
            [json!({"session_id": session, "block_id": block})]
        );
        assert_eq!(rex.history(&id)["runs"], before["runs"]);
    }
}

#[test]
fn rex_worker_binding_cannot_follow_another_profile_at_the_same_endpoint() {
    let rex = Rex::native(false, false, false);
    rex.worker();
    let old = rex.worker_destination();
    assert_eq!(old["launcher"], "local-rex");
    let issue = rex.issue();
    let path = rex.project.join(".trk/config.toml");
    let mut config: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let profile = config["launcher"]["profiles"]["local-rex"].clone();
    config["launcher"]["profiles"]
        .as_table_mut()
        .unwrap()
        .insert("another".into(), profile);
    config["launcher"]["use"] = toml::Value::try_from(["another"]).unwrap();
    std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
    let (ok, result) = rex.response(&["worker", "tick", "research"]);
    assert!(!ok, "{result}");
    assert!(result.to_string().contains("launcher profile identity"));
    assert_eq!(rex.worker_destination(), old);
    assert_eq!(rex.ok(&["show", &issue])["state"], "open");
    assert_eq!(
        rex.requests("session.new_window"),
        [] as [serde_json::Value; 0]
    );
}

#[test]
fn rex_worker_destinations_do_not_cross_checkout_or_profile_scopes() {
    let rex = Rex::native(false, false, false);
    rex.worker();
    let local = |repo: &str, extra: &[&str]| {
        let mut args = vec!["worker", "destination", "research", "--repo", repo];
        args.extend_from_slice(extra);
        rex.ok(&args)
    };
    for name in ["api", "web"] {
        let root = rex.project.join(name);
        assert!(
            StdCommand::new("git")
                .args(["init", "-q"])
                .arg(&root)
                .status()
                .unwrap()
                .success()
        );
        std::fs::create_dir(root.join(".trk")).unwrap();
        std::fs::write(
            root.join(".trk/config.toml"),
            r#"schema = 2
[workers.research]
query = "state=open"
slots = 1
rex_routing = "fixed"
[launcher.profiles.local-rex]
driver = "rex"
server = "unix:///fixture/rex.sock"
"#,
        )
        .unwrap();
        assert!(local(name, &[])["destination"].is_null());
    }
    let api = local("api", &["--rebind"]);
    let mut state = rex.state();
    let other = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    state["caller_target"]["session_id"] = other.into();
    state["session_targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({"kind":"session", "session_id":other, "label":"Web"}));
    rex.save_state(&state);
    let web = local("web", &["--rebind"]);
    assert_ne!(api["worker"], web["worker"]);
    assert_ne!(
        api["destination"]["launcher"],
        web["destination"]["launcher"]
    );
    assert_eq!(
        local("api", &[])["destination"]["session_id"],
        CALLER_SESSION
    );
    assert_eq!(local("web", &[])["destination"]["session_id"], other);
    assert_eq!(rex.worker_destination()["session_id"], CALLER_SESSION);
}

#[test]
fn rex_native_worker_destination_survives_closed_origin_pane() {
    let rex = Rex::native(false, false, false);
    rex.worker();
    // Every command is a fresh CLI process. Reopen SQLite as a restarted worker
    // would, without ever starting the real background supervisor.
    let destination = rex.worker_destination();
    assert_eq!(destination["endpoint"], "unix:///fixture/rex.sock");
    assert_eq!(destination["session_id"], CALLER_SESSION);
    let id = rex.issue();
    let mut state = rex.state();
    state["caller_target"] = Value::Null;
    state["session_targets"][0]["label"] = "Renamed destination".into();
    rex.save_state(&state);
    let output = rex
        .cmd()
        .env("REX_BLOCK", CALLER_BLOCK)
        .args(["--json", "worker", "tick", "research"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let tick: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(tick["data"]["results"][0]["status"], "started", "{tick:#}");
    rex.native_capture();
    assert_eq!(
        rex.history(&id)["runs"][0]["rex"]["session_id"],
        CALLER_SESSION
    );
    rex.close_claim(&id);

    let other_session = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    let other_block = "block:88888888-8888-4888-8888-888888888888";
    let mut state = rex.state();
    state["caller_target"] = json!({
        "kind": "block", "block_id": other_block, "session_id": other_session,
        "window_id": "window:ffffffff-ffff-4fff-8fff-ffffffffffff",
        "label": "Unrelated shell"
    });
    state["session_targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "kind": "session", "session_id": other_session, "label": "Unrelated destination"
        }));
    rex.save_state(&state);
    let next = rex.issue();
    let output = rex
        .cmd()
        .env("REX_BLOCK", other_block)
        .args(["--json", "worker", "tick", "research"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        rex.history(&next)["runs"][0]["rex"]["session_id"],
        CALLER_SESSION
    );
    assert_eq!(rex.worker_destination(), destination);
    let windows = rex.requests("session.new_window");
    assert_eq!(windows.len(), 2);
    assert!(
        windows
            .iter()
            .all(|window| window["session_id"] == CALLER_SESSION)
    );
    let resolutions = rex.requests("target.resolve");
    assert_eq!(
        resolutions
            .iter()
            .filter(|request| request["kinds"] == json!(["block"])
                && request["queries"] == json!([CALLER_BLOCK]))
            .count(),
        1
    );
    assert!(
        !resolutions
            .iter()
            .any(|request| request["queries"] == json!([other_block]))
    );
    assert!(
        resolutions
            .iter()
            .any(|request| request["kinds"] == json!(["session"])
                && request["queries"] == json!([CALLER_SESSION]))
    );
    assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
}

#[test]
fn rex_native_worker_destination_invalid_binding_refuses_without_retargeting() {
    for scenario in [
        "unbound",
        "gone",
        "missing-resolve-rpc",
        "malformed-resolve",
        "ambiguous-resolve",
        "duplicate-resolve",
        "wrong-query",
        "wrong-kind",
        "missing-session",
        "invalid-session",
        "wrong-session",
        "wrong-server",
        "wrong-host",
        "wrong-instance",
        "malformed-whoami",
        "unavailable",
        "endpoint-mismatch",
    ] {
        let rex = Rex::native(true, true, false);
        if scenario == "unbound" {
            rex.configure_fixed_worker();
        } else {
            rex.worker();
        }
        let before = rex.worker_destination();
        let id = rex.issue();
        match scenario {
            "unbound" => {}
            "gone" => {
                let mut state = rex.state();
                state["session_targets"] = json!([]);
                rex.save_state(&state);
            }
            "endpoint-mismatch" => {
                let path = rex.project.join(".trk/config.toml");
                let mut config: toml::Value =
                    toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
                config["launcher"]["profiles"]["local-rex"]["server"] =
                    "unix:///different/rex.sock".into();
                std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
            }
            mode => rex.mode(mode),
        }
        let (success, response) = rex.response(&["worker", "tick", "research"]);
        assert!(!success, "{scenario}: {response:#}");
        assert!(
            response.to_string().contains(
                "ask a human to `trk worker destination research --rebind` from a live Rex pane on the configured server"
            ),
            "{scenario}: {response:#}"
        );
        let history = rex.history(&id);
        assert_eq!(history["state"], "open", "{scenario}: {history:#}");
        assert!(history["claim"].is_null(), "{scenario}: {history:#}");
        assert_eq!(rex.worker_destination(), before, "{scenario}");
        assert!(rex.requests("session.new_window").is_empty(), "{scenario}");
        assert!(rex.requests("session.create").is_empty(), "{scenario}");
        assert!(
            rex.state()["windows"].as_array().unwrap().is_empty(),
            "{scenario}"
        );
        assert!(!rex.e.dir.path().join("fallback").exists(), "{scenario}");
        assert!(rex.executions().is_empty(), "{scenario}");
        assert!(rex.terminal_inputs().is_empty(), "{scenario}");
        assert_eq!(
            rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
            0,
            "{scenario}"
        );
    }
}

#[test]
fn rex_native_worker_destination_rebind_requires_explicit_human_authority() {
    let rex = Rex::native(false, false, false);
    rex.worker();
    let original = rex.worker_destination();
    let mut state = rex.state();
    let replacement = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    state["caller_target"]["session_id"] = replacement.into();
    state["session_targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "kind": "session", "session_id": replacement, "label": "Replacement"
        }));
    rex.save_state(&state);
    let output = rex
        .cmd()
        .env_remove("REX_BLOCK")
        .args(["--json", "worker", "destination", "research"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(rex.worker_destination(), original);
    let calls = rex.state()["calls"].clone();
    let output = rex
        .cmd()
        .env("TRK_ACTOR", "agent:omp:destination-test")
        .args(["--json", "worker", "destination", "research", "--rebind"])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    let response: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["error"]["code"], "not_permitted", "{response:#}");
    assert_eq!(rex.state()["calls"], calls);
    assert_eq!(rex.worker_destination(), original);
    rex.mode("wrong-session");
    assert!(
        !rex.response(&["worker", "destination", "research", "--rebind"])
            .0
    );
    assert_eq!(rex.worker_destination(), original);
    rex.mode("");
    rex.ok(&["worker", "destination", "research", "--rebind"]);
    let rebound = rex.worker_destination();
    assert_eq!(rebound["session_id"], replacement);
    assert_eq!(rebound["endpoint"], "unix:///fixture/rex.sock");
    assert_eq!(
        rex.requests("session.new_window"),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(rex.executions(), [] as [String; 0]);
    let id = rex.issue();
    rex.ok(&["worker", "tick", "research"]);
    assert_eq!(
        rex.history(&id)["runs"][0]["rex"]["session_id"],
        replacement
    );
}

#[test]
fn rex_native_worker_destination_obeys_selected_launcher_without_fallback() {
    for available in [true, false] {
        let rex = Rex::native(false, false, false);
        rex.configure_fixed_worker();
        let path = rex.project.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config["launcher"]["use"] = toml::Value::try_from(vec!["fallback", "local-rex"]).unwrap();
        if !available {
            config["launcher"]["profiles"]["fallback"]
                .as_table_mut()
                .unwrap()
                .insert(
                    "available".into(),
                    toml::Value::try_from(vec!["sh", "-c", "exit 1"]).unwrap(),
                );
        }
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
        let (success, response) = rex.response(&["worker", "destination", "research", "--rebind"]);
        assert_eq!(success, !available, "{response:#}");
        if available {
            assert!(rex.worker_destination().is_null());
            assert_eq!(
                rex.state()["calls"].as_array().unwrap().as_slice(),
                [] as [serde_json::Value; 0]
            );
        } else {
            assert_eq!(rex.worker_destination()["session_id"], CALLER_SESSION);
        }
        assert_eq!(
            rex.requests("session.new_window"),
            [] as [serde_json::Value; 0]
        );
        assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
        assert!(!rex.e.dir.path().join("fallback").exists());
        assert_eq!(rex.executions(), [] as [String; 0]);
    }
}

#[test]
fn rex_native_omp_worker_retains_owned_worktree_and_reacquires_slot_after_wait() {
    let rex = Rex::native(true, true, false);
    rex.worker();
    let ids = [rex.issue(), rex.issue()];
    let tick = rex.ok(&["worker", "tick", "research"]);
    assert_eq!(tick["results"][0]["status"], "started", "{tick:#}");
    let capture = rex.native_capture();
    let launched = tick["results"][0]["issue"].as_str().unwrap();
    let other = ids.iter().find(|id| id.as_str() != launched).unwrap();
    let history = rex.history(launched);
    let actor = history["claim"]["actor"].as_str().unwrap();
    let run = history["runs"][0]["id"].as_str().unwrap();
    let terminal = history["claim"]["terminal"].clone();
    assert_eq!(history["runs"][0]["branch"], format!("trk/{launched}"));
    assert_eq!(capture["cwd"], history["runs"][0]["rex"]["cwd"]);
    assert_ne!(capture["cwd"], json!(rex.project.canonicalize().unwrap()));
    assert_eq!(capture["cwd"], history["runs"][0]["worktree"]);
    assert!(Path::new(capture["cwd"].as_str().unwrap()).is_dir());
    assert_eq!(
        rex.state()["windows"][0]["label"],
        format!("{launched} · Same title")
    );
    let mut state = rex.state();
    state["windows"][0]["label"] = "My renamed work".into();
    rex.save_state(&state);
    rex.actor_ok(
        actor,
        &[
            "wait",
            launched,
            "-r",
            "Await the native session's decision",
        ],
    );
    let waiting_tick = rex.ok(&["worker", "tick", "research", "--dry-run"]);
    assert_eq!(waiting_tick["owned"], 1);
    assert_eq!(waiting_tick["occupied"], 0);
    assert_eq!(waiting_tick["results"][0]["issue"], *other);
    assert_eq!(rex.history(other)["state"], "open");
    assert_eq!(rex.executions(), ["omp"]);
    assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);

    // Changing future worker placement must not migrate an already-pinned run.
    let next_session = "session:eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
    let mut state = rex.state();
    state["caller_target"]["session_id"] = next_session.into();
    state["session_targets"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "kind": "session", "session_id": next_session, "label": "Next worker destination"
        }));
    rex.save_state(&state);
    rex.ok(&["worker", "destination", "research", "--rebind"]);
    let config = rex.project.join(".trk/config.toml");
    let default_route = std::fs::read_to_string(&config)
        .unwrap()
        .replace("\nrex_routing = 'fixed'", "");
    std::fs::write(config, default_route).unwrap();
    assert_eq!(
        rex.ok(&["worker", "destination", "research"])["rex_routing"],
        "repository"
    );

    let resumed = rex.ok(&[
        "resume",
        launched,
        "--message",
        "Continue the owned worktree",
    ]);
    assert_eq!(resumed["delivered"], true);
    let continued = rex.history(launched);
    assert_eq!(continued["claim"]["actor"], actor);
    assert_eq!(continued["claim"]["terminal"], terminal);
    assert_eq!(continued["runs"][0]["id"], run);
    assert_eq!(continued["runs"][0]["rex"], history["runs"][0]["rex"]);
    assert!(
        rex.terminal_inputs()
            .iter()
            .all(|input| input["session_id"] == CALLER_SESSION)
    );
    assert_eq!(continued["runs"].as_array().unwrap().len(), 1);
    let resumed_tick = rex.ok(&["worker", "tick", "research"]);
    assert_eq!(resumed_tick["occupied"], 1);
    assert_eq!(resumed_tick["results"], json!([]));
    assert_eq!(rex.executions(), ["omp"]);
    assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 1);
    assert_eq!(rex.state()["windows"][0]["label"], "My renamed work");

    rex.close_claim(launched);
    std::fs::remove_file(rex.e.dir.path().join("native.json")).unwrap();
    let replacement = rex.ok(&["worker", "tick", "research"]);
    assert_eq!(
        replacement["results"][0]["status"], "started",
        "{replacement:#}"
    );
    assert_eq!(replacement["results"][0]["issue"], other.as_str());
    let next = rex.native_capture();
    assert_eq!(rex.history(launched)["state"], "closed");
    assert_eq!(rex.history(other)["state"], "claimed");
    assert_eq!(
        rex.history(other)["runs"][0]["branch"],
        format!("trk/{other}")
    );
    let state = rex.state();
    let [project_session] = state["sessions"].as_array().unwrap().as_slice() else {
        panic!("expected one repository session: {}", state["sessions"]);
    };
    let root = rex.e.repo();
    assert_eq!(
        project_session["payload"]["label"],
        root.file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(
        rex.history(other)["runs"][0]["rex"]["session_id"],
        project_session["id"]
    );
    assert_ne!(next["env"]["TRK_RUN_ID"], capture["env"]["TRK_RUN_ID"]);
    assert_ne!(next["cwd"], capture["cwd"]);
    assert_eq!(rex.executions(), ["omp", "omp"]);
    assert_eq!(rex.state()["windows"].as_array().unwrap().len(), 2);
    assert_eq!(
        rex.ok(&["worker", "tick", "research", "--dry-run"])["occupied"],
        1
    );
}

#[test]
fn rex_native_omp_lost_window_reply_recovers_registered_launch_without_replaying_creation() {
    let rex = Rex::native(false, false, false);
    let id = rex.issue();
    rex.mode("lost-reply");
    rex.ok(&["run", &id]);
    rex.native_capture();
    assert_eq!(rex.history(&id)["state"], "claimed");
    assert_eq!(
        rex.state()["windows"][0]["label"],
        format!("{id} · Same title")
    );
    let mut state = rex.state();
    state["windows"][0]["label"] = "Recovered work".into();
    rex.save_state(&state);
    assert!(!rex.response(&["run", &id]).0);
    assert_eq!(rex.requests("session.create"), [] as [serde_json::Value; 0]);
    assert_eq!(rex.requests("session.new_window").len(), 1);
    assert_eq!(rex.executions(), ["omp"]);
    assert_eq!(rex.state()["windows"][0]["label"], "Recovered work");
}

#[test]
fn rex_native_window_label_bounds_and_sanitizes_untrusted_titles() {
    let rex = Rex::native(false, false, false);
    let title = format!(
        "bad\n\t\u{001b}\u{009b}\u{061c}\u{200e}\u{200f}\u{202e}\u{2066}雪{}",
        "界".repeat(200)
    );
    let id = rex.ok(&["create", "--repo", ".", &title, "--type", "research"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    rex.ok(&["run", &id]);
    rex.native_capture();
    let state = rex.state();
    let label = state["windows"][0]["label"].as_str().unwrap();
    let prefix = format!("{id} · bad    雪");
    assert_eq!(
        label,
        format!("{prefix}{}", "界".repeat(128 - prefix.chars().count()))
    );
}

#[test]
fn rex_native_launch_omits_unsupported_window_label_metadata() {
    for mode in ["unsupported-window-label", "invalid-window-label"] {
        let rex = Rex::native(false, false, false);
        rex.mode(mode);
        let id = rex.issue();
        rex.ok(&["run", &id]);
        rex.native_capture();
        assert_eq!(rex.history(&id)["state"], "claimed");
        let requests = rex.requests("session.new_window");
        assert_eq!(requests.len(), 1);
        assert!(requests[0].get("window_label").is_none());
    }
}

macro_rules! native_contract_tests {
    ($launch:ident, $delivery:ident, $harness:literal) => {
        #[test]
        fn $launch() {
            native_launch_contract($harness);
        }
        #[test]
        fn $delivery() {
            native_delivery_contract($harness);
        }
    };
}

native_contract_tests!(rex_native_omp_launch, rex_native_omp_delivery, "omp");
native_contract_tests!(
    rex_native_claude_launch,
    rex_native_claude_delivery,
    "claude-code"
);
native_contract_tests!(rex_native_codex_launch, rex_native_codex_delivery, "codex");
native_contract_tests!(rex_native_pi_launch, rex_native_pi_delivery, "pi");
#[test]
fn schema2_workers_ignore_user_definitions_and_require_complete_project_records() {
    let rex = Rex::new(false, false);
    std::fs::create_dir_all(rex.e.user_dir()).unwrap();
    std::fs::write(
        rex.e.user_dir().join("config.toml"),
        "schema = 2\n[workers.research]\nquery = 'state=open'\nslots = 5\n",
    )
    .unwrap();
    let id = rex.issue();
    assert!(!rex.response(&["worker", "tick", "research", "--dry-run"]).0);
    rex.worker();
    let preview = rex.ok(&["worker", "tick", "research", "--dry-run"]);
    assert_eq!(preview["slots"], 1);
    assert_eq!(preview["results"][0]["issue"], id);
    assert_eq!(preview["results"][0]["status"], "preview");
}
