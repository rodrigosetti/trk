//! End-to-end tests that run the `trk` binary.
#![allow(
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::fmt::Write as _;
use std::io::Write;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};

use assert_cmd::Command;
use serde_json::{Value, json};

mod support;

#[path = "support/process.rs"]
mod fixture_process;

#[path = "cli/fixture_lifetime.rs"]
mod fixture_lifetime;

#[path = "cli/pty.rs"]
mod pty;

#[path = "cli/restart.rs"]
mod restart;

#[path = "cli/check_watch.rs"]
mod check_watch;

#[path = "cli/observe.rs"]
mod observe;

#[path = "cli/resume.rs"]
mod resume;

#[path = "cli/recovery.rs"]
mod recovery;

#[path = "cli/gc.rs"]
mod gc;

#[path = "cli/launcher.rs"]
mod launcher;

#[path = "cli/herdr_launch.rs"]
mod herdr_launch;

#[path = "cli/rex_launch.rs"]
mod rex_launch;

#[path = "cli/type_install.rs"]
mod type_install;

#[path = "cli/default_type.rs"]
mod default_type;

#[path = "cli/base.rs"]
mod base;

#[path = "cli/verify.rs"]
mod verify;

#[path = "cli/user_config.rs"]
mod user_config;

#[path = "cli/install_detection.rs"]
mod install_detection;
#[path = "cli/install_guided.rs"]
mod install_guided;
#[path = "cli/install_guided_modes.rs"]
mod install_guided_modes;
#[path = "cli/install_source.rs"]
mod install_source;
#[path = "cli/skill.rs"]
mod skill;
#[path = "cli/upgrade.rs"]
mod upgrade;

#[path = "cli/monorepo.rs"]
mod monorepo;

#[path = "cli/check_colors.rs"]
mod check_colors;

#[path = "cli/check_output.rs"]
mod check_output;

#[path = "cli/epics.rs"]
mod epics;

#[path = "cli/tags.rs"]
mod tags;

#[path = "cli/run_foreground.rs"]
mod run_foreground;

#[path = "cli/listing.rs"]
mod listing;

#[path = "cli/issue_commands.rs"]
mod issue_commands;

#[path = "cli/mutation_receipts.rs"]
mod mutation_receipts;

#[path = "cli/filing.rs"]
mod filing;

#[path = "cli/issue_contracts.rs"]
mod issue_contracts;

#[path = "cli/import_plan.rs"]
mod import_plan;

#[path = "cli/import_recovery.rs"]
mod import_recovery;

#[path = "cli/check_execution.rs"]
mod check_execution;

#[path = "cli/check_recovery.rs"]
mod check_recovery;

#[path = "cli/session_files.rs"]
mod session_files;

#[path = "cli/installation.rs"]
mod installation;

#[path = "cli/pretty.rs"]
mod pretty;

#[path = "cli/run_launch.rs"]
mod run_launch;

#[path = "cli/run_query.rs"]
mod run_query;

#[path = "cli/worker.rs"]
mod worker;

#[path = "cli/run_worktree.rs"]
mod run_worktree;
#[path = "cli/session_supervisor.rs"]
mod session_supervisor;

#[path = "cli/session_delivery.rs"]
mod session_delivery;

#[path = "cli/waiting_checks.rs"]
mod waiting_checks;

#[path = "cli/queue.rs"]
mod queue;

#[path = "cli/ergonomics.rs"]
mod ergonomics;

#[path = "cli/dashboard_wait.rs"]
mod dashboard_wait;

#[path = "cli/blockers.rs"]
mod blockers;

#[path = "cli/graph.rs"]
mod graph;

fn local_host() -> String {
    trk_core::system::hostname().unwrap().to_owned()
}

struct Env {
    dir: support::FixtureDir,
    path: Option<std::ffi::OsString>,
}

impl Env {
    fn new() -> Env {
        let e = Self::named();
        e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(vec!["herdr"]).unwrap();
        });
        e
    }

    /// Deterministic schema-2 resources, independent of host tool detection.
    fn named() -> Env {
        Self::named_in(support::FixtureDir::new(tempfile::tempdir().unwrap()))
    }

    fn named_in(dir: support::FixtureDir) -> Env {
        let e = Self::install_in(dir, true);
        let config = trk_core::seed::BUNDLE_CONFIG
            .replace("{{COMPOSITION}}", "local")
            .replace("{{EMAIL_LINE}}", "email = 'alice@example.com'");
        let mut table: toml::Table = toml::from_str(&config).unwrap();
        table["run"]
            .as_table_mut()
            .unwrap()
            .insert("base".into(), "main".into());
        // This fixture defines its own Git-only types and routes, including
        // research. Import standard resources without inheriting filing defaults.
        table.remove("use");
        table.insert(
            "issues".into(),
            toml::Table::from_iter([("default_type".into(), "change".into())]).into(),
        );
        let types = [
            "change",
            "feature",
            "bug",
            "refactor",
            "optimization",
            "performance",
            "cleanup",
            "research",
            "plan",
            "ops",
            "trk_config",
            "review",
        ];
        let mut definitions = toml::Table::new();
        let mut routes = toml::Table::new();
        for name in types {
            definitions.insert(
                name.into(),
                toml::Value::Table(toml::Table::from_iter([(
                    "fields".into(),
                    toml::Value::Array(vec![]),
                )])),
            );
            routes.insert(
                name.into(),
                toml::Value::Table(toml::Table::from_iter([
                    ("type".into(), format!("types.{name}").into()),
                    ("agent".into(), "std.agents.implementer".into()),
                    ("workflow".into(), "workflows.fixture".into()),
                ])),
            );
        }
        table.insert("types".into(), definitions.into());
        table.insert("routes".into(), routes.into());
        table.insert(
            "workflows".into(),
            toml::from_str::<toml::Value>(
                "[fixture]\nextends = 'std.workflows.repository_change'\n",
            )
            .unwrap(),
        );
        table.insert(
            "bindings".into(),
            toml::from_str::<toml::Value>(
                "[landing]\n'workflows.fixture' = 'std.landings.local_merge'\n",
            )
            .unwrap(),
        );
        table.insert("compute".into(), toml::from_str::<toml::Value>(
            "default = 'compute.test'\n[profiles.test]\nextends = 'std.compute.normal'\nharness = 'harnesses.omp'\n").unwrap());
        table.insert(
            "harnesses".into(),
            toml::from_str::<toml::Value>("[omp]\nextends = 'std.harnesses.omp'\n").unwrap(),
        );
        table.insert("agents".into(), toml::from_str::<toml::Value>(
            "[researcher]\nextends = 'std.agents.researcher'\n[worker]\nextends = 'std.agents.implementer'\n").unwrap());
        table.insert("prompts".into(), toml::Table::new().into());
        table["launcher"]["use"] = toml::Value::try_from(vec!["herdr", "hc"]).unwrap();
        std::fs::write(
            e.trk_dir().join("config.toml"),
            toml::to_string_pretty(&table).unwrap(),
        )
        .unwrap();
        e
    }

    fn with_install(minimal: bool) -> Env {
        Self::install_in(
            support::FixtureDir::new(tempfile::tempdir().unwrap()),
            minimal,
        )
    }

    fn install_in(dir: support::FixtureDir, minimal: bool) -> Env {
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec!["remote", "add", "origin", "git@github.com:acme/orch.git"],
            vec![
                "-c",
                "user.email=t@e.st",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        ] {
            assert!(
                StdCommand::new("git")
                    .current_dir(&repo)
                    .args(&args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let e = Env { dir, path: None };
        if minimal {
            e.ok(&["install", "--minimal"]);
        } else {
            e.ok(&["install"]);
        }
        e
    }

    fn repo(&self) -> PathBuf {
        self.dir.path().join("repo")
    }

    /// Explicit installation path for this isolated test.
    fn trk_dir(&self) -> PathBuf {
        self.repo().join(".trk")
    }

    fn user_dir(&self) -> PathBuf {
        self.dir.path().join("user-config")
    }

    fn cmd(&self) -> Command {
        Command::from_std(self.std_cmd())
    }

    fn std_cmd(&self) -> StdCommand {
        let mut c = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
        if let Some(path) = &self.path {
            c.env("PATH", path);
        }
        self.dir
            .bind(&mut c)
            .current_dir(self.repo())
            // No ~/.claude here: the skill's Claude Code link is opt-in per test.
            .env("TRK_USER_DIR", self.user_dir())
            .env("HOME", self.dir.path().join("home"))
            .env("GIT_CEILING_DIRECTORIES", self.dir.path())
            .env("TRK_HOME", self.trk_dir())
            .env("TRK_ACTOR", "human:alice@example.com")
            .env("TRK_NOW", "2026-11-20T10:00:00Z")
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_DIR")
            // Fixture PTYs are not the terminal hosting the test runner.
            // Rex tests opt back in with their own explicit endpoint and pane.
            .env_remove("REX_BLOCK")
            .env_remove("REX_SERVER")
            .env_remove("REX_CLIENT");
        c
    }

    /// The same command with the clock moved to `now`.
    fn at(&self, now: &str, args: &[&str]) -> Value {
        let out = self
            .cmd()
            .env("TRK_NOW", now)
            .arg("--json")
            .args(args)
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["ok"], true, "{args:?} failed: {v:#}");
        v["data"].clone()
    }

    fn create(&self, args: &[&str]) -> String {
        let mut a = vec!["create", "--repo", "."];
        a.extend_from_slice(args);
        self.ok(&a)["id"].as_str().unwrap().to_string()
    }

    fn claim_gate(&self, id: &str) {
        self.claim_gate_at(id, "2026-11-20T10:00:00Z");
    }

    fn gate_route(&self) {
        self.configure(|config| {
            config["launcher"]["profiles"]
                .as_table_mut()
                .unwrap()
                .entry("gate-fixture")
                .or_insert_with(|| {
                    toml::Value::try_from(json!({"send": ["false"], "exists": ["false"]})).unwrap()
                });
        });
    }

    fn claim_gate_at(&self, id: &str, now: &str) {
        self.gate_route();
        let mut store = trk_core::Store::open(
            &self.trk_dir().join("trk.db"),
            trk_core::StoreOpts {
                now: Some(now.parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        store
            .write("human:alice@example.com", false, |ctx| {
                ctx.claim(
                    id,
                    trk_core::ops::ClaimOpts {
                        worktree: Some(self.repo().to_string_lossy().into_owned()),
                        terminal: Some(format!("gate-{id}")),
                        host: Some(local_host()),
                        launcher: Some("gate-fixture".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }

    /// Author a project-owned executable gate, rather than submitting shell text to wait.
    fn gate(&self, id: &str, body: &str) -> String {
        self.gate_in(&self.repo(), id, body)
    }

    fn gate_in(&self, project: &Path, id: &str, body: &str) -> String {
        use std::os::unix::fs::PermissionsExt;
        static NEXT_GATE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let name = format!(
            "fixture-{}",
            NEXT_GATE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let mut command = self.cmd();
        command.current_dir(project);
        let shown = resume::success(command, &["show", id]);
        let claim = if shown["claim"].is_object() {
            &shown["claim"]
        } else {
            &shown["waiting"]["original_claim"]
        };
        let repo = self.repo();
        let cwd = claim["worktree"]
            .as_str()
            .map_or_else(|| repo.clone(), PathBuf::from);
        let config_path = project.join(".trk/config.toml");
        let mut text = std::fs::read_to_string(&config_path).unwrap();
        let config: toml::Table = toml::from_str(&text).unwrap();
        let base = config
            .get("run")
            .and_then(|run| run.get("base"))
            .and_then(toml::Value::as_str)
            .unwrap_or("main");
        let branch = StdCommand::new("git")
            .current_dir(&cwd)
            .args(["branch", "--show-current"])
            .output()
            .unwrap();
        let quote = |text: &str| format!("'{}'", text.replace('\'', "'\\''"));
        let response = |outcome| {
            quote(
                &json!({
                    "protocol": "gate-v1", "outcome": outcome, "summary": body, "facts": {}
                })
                .to_string(),
            )
        };
        let handler = format!(
            "#!/bin/sh\ncat >/dev/null\nexport TRK_ISSUE={} TRK_REPO={} TRK_WORKTREE={} TRK_BRANCH={} TRK_BASE={}\ncd {} || exit 1\nexec 3>&1\nexec >&2\nfinish() {{ status=$?; trap - 0; case \"$status\" in 0) printf '%s\\n' {} >&3;; 75) printf '%s\\n' {} >&3;; *) printf '%s\\n' {} >&3;; esac; exit 0; }}\ntrap finish 0\n{}\n",
            quote(id),
            quote(repo.to_str().unwrap()),
            quote(cwd.to_str().unwrap()),
            quote(String::from_utf8_lossy(&branch.stdout).trim()),
            quote(base),
            quote(cwd.to_str().unwrap()),
            response("satisfied"),
            response("pending"),
            response("needs_attention"),
            body,
        );
        let handler_path = project.join(".trk").join(&name);
        std::fs::write(&handler_path, handler).unwrap();
        std::fs::set_permissions(&handler_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let definition = format!(
            "\n[gates.{name}]\ndescription = 'Fixture prerequisite'\npurpose = 'prerequisite'\nparameters = {{}}\npermissions = []\ninterval = '5m'\nhandler = {{ kind = 'executable', argv = ['./{name}'], protocol = 'gate-v1' }}\ndisplay = {{ fields = [], link_hosts = [] }}\n"
        );
        let issue_type = shown["type"].as_str().unwrap();
        let workflow = config["routes"][issue_type]["workflow"]
            .as_str()
            .unwrap()
            .strip_prefix("workflows.")
            .unwrap();
        let header = format!("[workflows.{workflow}]");
        if let Some(start) = text.find(&header) {
            let start = start + header.len();
            let end = text[start..]
                .find("\n[")
                .map_or(text.len(), |end| start + end);
            let section = &text[start..end];
            let gates = config["workflows"][workflow]
                .get("gates")
                .and_then(toml::Value::as_array);
            let mut gates = gates.cloned().unwrap_or_default();
            gates.push(format!("gates.{name}").into());
            let line = format!("gates = {}", toml::Value::Array(gates));
            let replacement = if let Some(start) = section.find("gates =") {
                let end = start + section[start..].find(']').unwrap() + 1;
                format!("{}{}{}", &section[..start], line, &section[end..])
            } else {
                format!("\n{line}{section}")
            };
            text.replace_range(start..end, &replacement);
        } else {
            writeln!(
                text,
                "\n{header}\nextends = 'std.workflows.repository_change'\ngates = ['gates.{name}']"
            )
            .unwrap();
        }
        text.push_str(&definition);
        let mut replacement = tempfile::NamedTempFile::new_in(project.join(".trk")).unwrap();
        replacement.write_all(text.as_bytes()).unwrap();
        replacement.persist(config_path).unwrap();
        name
    }

    fn wait_gate(&self, id: &str, body: &str, options: &[&str]) -> Value {
        let gate = self.gate(id, body);
        self.wait_named(id, &gate, options)
    }

    fn wait_named(&self, id: &str, gate: &str, options: &[&str]) -> Value {
        let shown = self.ok(&["show", id]);
        let claim = if shown["claim"].is_object() {
            &shown["claim"]
        } else {
            &shown["waiting"]["original_claim"]
        };
        let mut command = self.cmd();
        if let Some(actor) = claim["actor"].as_str() {
            command.env("TRK_ACTOR", actor);
        }
        let mut args = vec!["wait", id, "--gate", gate];
        if !options
            .iter()
            .any(|option| matches!(*option, "--reason" | "-r"))
        {
            args.extend(["--reason", "testing"]);
        }
        args.extend_from_slice(options);
        resume::success(command, &args)
    }

    /// Claim an issue and leave it waiting on an authored project gate.
    fn waiting(&self, title: &str, body: &str) -> String {
        let id = self.create(&[title]);
        self.claim_gate(&id);
        self.wait_gate(&id, body, &[]);
        id
    }

    fn configure(&self, update: impl FnOnce(&mut toml::Table)) {
        let path = self.trk_dir().join("config.toml");
        let mut table: toml::Table =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        update(&mut table);
        std::fs::write(path, toml::to_string_pretty(&table).unwrap()).unwrap();
    }

    fn set_config(&self, from: &str, to: &str) {
        let p = self.trk_dir().join("config.toml");
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(from), "config.toml has no '{from}'");
        std::fs::write(&p, text.replace(from, to)).unwrap();
    }

    /// Run with --json; returns (exit code, envelope).
    fn run(&self, args: &[&str]) -> (i32, Value) {
        let out = self.cmd().arg("--json").args(args).output().unwrap();
        let code = out.status.code().unwrap_or(-1);
        let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
            panic!(
                "{args:?}: not JSON ({e}); status: {}; stderr: {:?}; stdout: {:?}",
                out.status,
                String::from_utf8_lossy(&out.stderr),
                String::from_utf8_lossy(&out.stdout)
            )
        });
        (code, v)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let (code, v) = self.run(args);
        assert_eq!(code, 0, "{args:?} failed: {v:#}");
        assert_eq!(v["ok"], true);
        v["data"].clone()
    }

    fn err(&self, args: &[&str], exit: i32, code: &str) -> Value {
        let (c, v) = self.run(args);
        assert_eq!(v["ok"], false, "{args:?}: expected an error, got {v:#}");
        assert_eq!(v["error"]["code"], code, "{args:?}: {v:#}");
        assert_eq!(c, exit, "{args:?}: {v:#}");
        v["error"].clone()
    }
}

#[test]
fn issue_lifecycle_and_json_format() {
    let e = Env::new();
    let lease_issue = e.create(&["Add claim leases", "-p", "p1"]);
    let b = e.create(&[
        "-t",
        "Use leases",
        "--blocked-by",
        &lease_issue,
        "--type",
        "bug",
    ]);
    let v = e.ok(&["show", &lease_issue]);
    assert_eq!(v["state"], "open");
    assert_eq!(v["priority"], "P1");
    assert_eq!(v["type"], "change");
    assert!(v.get("agent").is_none());
    assert_eq!(v["deps"]["blocks"][0]["id"], json!(b));
    assert_eq!(v["derived"]["ready"], true);
    assert_eq!(e.ok(&["show", &b])["type"], "bug");
    assert_eq!(e.ok(&["list", "type=bug"])[0]["id"], json!(b));

    // By default, ready requires every blocker to be closed as done.
    let ready = e.ok(&["ready"]);
    assert_eq!(ready.as_array().unwrap().len(), 1);
    assert_eq!(ready[0]["id"], json!(lease_issue));
    e.err(&["claim", &b], 5, "blocked");

    // Edit, note, claim.
    e.ok(&[
        "edit",
        &lease_issue,
        "-t",
        "Add leases to claims",
        "--type",
        "research",
    ]);
    e.ok(&["edit", &lease_issue, "--type", "change"]);
    assert_eq!(e.ok(&["show", &lease_issue])["type"], "change");
    e.ok(&["note", &lease_issue, "start with the sweep"]);
    e.claim_gate(&lease_issue);
    let v = e.ok(&["show", &lease_issue]);
    assert_eq!(v["state"], "claimed");
    assert_eq!(v["claim"]["actor"], "human:alice@example.com");
    assert!(v["claim"]["worktree"].as_str().unwrap().ends_with("/repo"));

    // The accepted gate releases the claim and freezes its schedule.
    let v = e.wait_gate(
        &lease_issue,
        "true",
        &["--every", "2m", "--reason", "inspect report"],
    );
    assert_eq!(v["state"], "waiting");
    assert_eq!(v["claim"], Value::Null);
    assert_eq!(v["waiting"]["kind"], "gated");
    assert_eq!(v["waiting"]["schedule"]["interval_seconds"], 120);
    assert_eq!(v["derived"]["due"], true);
    // A waiting blocker still blocks.
    assert_eq!(
        e.ok(&["ready"]).as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(e.ok(&["list", "due"])[0]["id"], json!(lease_issue));

    let shown = e.ok(&["show", &lease_issue, "--with", "notes,events,claims"]);
    let waiting = &shown["waiting"];
    assert_eq!(waiting["kind"], "gated");
    assert_eq!(waiting["pending_work"], "inspect report");
    assert_eq!(waiting["original_claim"]["issue_id"], lease_issue);
    let events = shown["events"].as_array().unwrap();
    let acceptance = events.iter().find(|event| event["op"] == "wait").unwrap();
    let release = events.last().unwrap();
    assert_eq!(release["op"], "release");
    assert_eq!(release["payload"]["reason"], "waiting");
    assert_eq!(waiting["wait_id"], acceptance["payload"]["wait_id"]);
    assert_eq!(waiting["revision"], release["seq"]);
    assert_eq!(waiting["original_claim"]["id"], release["payload"]["claim"]);
    assert_eq!(
        waiting["original_claim"]["worktree"],
        shown["claims"][0]["worktree"]
    );

    // A prerequisite without a live session reopens for its pending work.
    let r = e.ok(&["queue", "run"]);
    assert_eq!(r["busy"], false);
    assert_eq!(r["results"][0]["result"], "pass_reopened");
    let v = e.ok(&["show", &lease_issue]);
    assert_eq!(v["state"], "open");
    assert_eq!(v["close_reason"], Value::Null);
    assert_eq!(v["waiting"], Value::Null);
    e.ok(&["close", &lease_issue, "-m", "Report reviewed"]);
    assert_eq!(e.ok(&["ready"])[0]["id"], json!(b));

    // Close by hand with a note; reopen; cancel.
    e.ok(&["claim", &b]);
    e.ok(&["close", &b, "-m", "shipped in 1.2"]);
    let v = e.ok(&["show", &b]);
    assert_eq!(v["notes"][0]["body"], "shipped in 1.2");
    assert_eq!(e.ok(&["reopen", &b, "-m", "regressed"])["state"], "open");
    assert_eq!(
        e.ok(&["close", &b, "--abandoned"])["close_reason"],
        "abandoned"
    );
    assert_eq!(e.ok(&["list", "reason=abandoned"])[0]["id"], json!(b));
    let log = e.ok(&["log", &b]);
    let ops: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["op"].as_str().unwrap())
        .collect();
    assert_eq!(
        ops,
        [
            "create", "dep_add", "claim", "note", "close", "release", "note", "reopen", "close"
        ]
    );

    // Views, fields, jsonl.
    let rows = e.ok(&["list", "state=closed", "--fields", "id,state,reason"]);
    assert_eq!(rows[0].as_object().unwrap().len(), 3);
    assert_eq!(
        e.ok(&["list", "@open"]).as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    let out = e
        .cmd()
        .args(["--format", "jsonl", "list"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().count(), 2);
    let who = e.ok(&["whoami", "--repo", "."]);
    assert_eq!(who["issues"]["closed"], 2);
    assert_eq!(who["default_type"], "change");
    assert!(who.get("prefix").is_none());
    assert_eq!(who["skill"], "current");
    assert!(who["db"].as_str().unwrap().ends_with("/repo/.trk/trk.db"));
    assert!(who.get("project").is_none() && who.get("repo").is_none());
    assert!(who.get("default_agent").is_none());
}

/// A runner and every check group it starts are cleaned up even on assertion
/// failure. The shell publishes its group before starting any descendants.
struct CheckRunner {
    child: std::process::Child,
    group_file: PathBuf,
}

impl CheckRunner {
    fn spawn(e: &Env) -> Self {
        let mut command = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .args(["--json", "queue", "run", "--all"])
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        Self::spawn_command(e, command)
    }

    fn spawn_command(e: &Env, mut command: StdCommand) -> Self {
        let child = e
            .dir
            .bind(&mut command)
            .current_dir(e.repo())
            .env("HOME", e.dir.path().join("home"))
            .env("TRK_USER_DIR", e.user_dir())
            .env("TRK_HOME", e.trk_dir())
            .env("TRK_ACTOR", "human:alice@example.com")
            .env("TRK_NOW", "2026-11-20T10:00:00Z")
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_DIR")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .process_group(0)
            .spawn()
            .unwrap();
        Self {
            child,
            group_file: e.repo().join("check-shell"),
        }
    }

    fn ready(&self) -> i64 {
        let mut pgid = None;
        check_wait_until("the check shell to publish its group", || {
            pgid = std::fs::read_to_string(&self.group_file)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            pgid.is_some()
        });
        pgid.unwrap()
    }

    fn descendant_ready(&self) -> i64 {
        let path = self.group_file.with_file_name("check-child");
        let mut pid = None;
        check_wait_until("the TERM-resistant descendant to start", || {
            pid = std::fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            pid.is_some()
        });
        pid.unwrap()
    }

    fn signal(&self, signal: &str) {
        assert!(check_signal(i64::from(self.child.id()), signal));
    }

    fn kill_group(&mut self) {
        // The unreaped leader pins this fixture's group ID.
        assert!(self.child.try_wait().unwrap().is_none());
        assert!(check_signal(-i64::from(self.child.id()), "-KILL"));
    }

    fn wait(&mut self) -> std::process::ExitStatus {
        let mut status = None;
        check_wait_until("the check runner to exit", || {
            status = self.child.try_wait().unwrap();
            status.is_some()
        });
        status.unwrap()
    }
}

impl Drop for CheckRunner {
    fn drop(&mut self) {
        if !matches!(self.child.try_wait(), Ok(None)) {
            return;
        }
        // A CLI proxy and its request executor can share the group. Give both
        // a chance to stop before reaping the group leader.
        check_signal(-i64::from(self.child.id()), "-TERM");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
        while std::time::Instant::now() < deadline {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        // Freeze the still-owned runner before looking for independently
        // grouped gate children. A readiness file can describe an earlier
        // runner's group; only direct group leaders of this Child qualify.
        check_signal(i64::from(self.child.id()), "-STOP");
        if let Ok(output) = StdCommand::new("ps")
            .args(["-ax", "-o", "pid=,ppid=,pgid="])
            .output()
        {
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let mut columns = line.split_whitespace();
                let pid = columns.next().and_then(|s| s.parse::<i64>().ok());
                let parent = columns.next().and_then(|s| s.parse::<u32>().ok());
                let group = columns.next().and_then(|s| s.parse::<i64>().ok());
                if parent == Some(self.child.id())
                    && let Some(group) = group.filter(|group| Some(*group) == pid)
                {
                    check_signal(-group, "-KILL");
                }
            }
        }
        check_signal(-i64::from(self.child.id()), "-KILL");
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn check_signal(target: i64, signal: &str) -> bool {
    StdCommand::new("kill")
        .args([signal, "--", &target.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn check_wait_until(description: &str, mut ready: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !ready() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for {description}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn check_group_alive(pgid: i64) -> bool {
    let output = StdCommand::new("ps")
        .args(["-ax", "-o", "pgid=,stat="])
        .output()
        .unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .any(|line| {
            let mut columns = line.split_whitespace();
            columns.next().and_then(|s| s.parse::<i64>().ok()) == Some(pgid)
            // An orphan zombie cannot execute a check. Do not wait on init's
            // platform-dependent reaping schedule.
            && columns.next().is_some_and(|state| !state.starts_with('Z'))
        })
}

fn assert_check_busy(e: &Env, pid: u32, process_group: i64) {
    let second = e.ok(&["queue", "run", "--all"]);
    assert_eq!(second["busy"], true, "{second:#}");
    assert_eq!(
        second["results"].as_array().unwrap().as_slice(),
        [] as [serde_json::Value; 0]
    );
    assert_eq!(second["holder"]["pid"], pid);
    let status = e.ok(&["whoami"]);
    assert_eq!(status["queue_running"]["pid"], pid);
    for executions in [&second["holder"]["executions"], &status["queue_executions"]] {
        assert!(
            executions
                .as_array()
                .unwrap()
                .iter()
                .any(|execution| execution["pid"] == pid && execution["pgid"] == process_group)
        );
    }
}

/// The descendant handles TERM without terminating, forcing group-wide
/// escalation. Its readiness file is published only after installing the trap.
const STUBBORN_CHECK: &str = r#"
    echo $$ > "$TRK_REPO/check-shell"
    python3 -c '
import fcntl, os, pathlib, signal, time
root = pathlib.Path(os.environ["_TRK_TEST_LIFETIME"])
repo = pathlib.Path(os.environ["TRK_REPO"])
def alive(owner):
    try:
        fcntl.flock(owner, fcntl.LOCK_SH | fcntl.LOCK_NB)
    except BlockingIOError:
        return True
    return False
with (root / "fixture-processes").open("rb") as participant, (root / "fixture-owner").open("rb") as owner:
    fcntl.flock(participant, fcntl.LOCK_SH)
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    if alive(owner):
        (repo / "check-child").write_text(str(os.getpid()))
    while alive(owner) and not (repo / "check-child-release").exists():
        time.sleep(0.02)
' &
    child=$!; wait "$child"; exit 75"#;

/// Stateful Herdr boundary: names survive commands just as user renames do.
struct WaitingUi {
    e: Env,
    bin: PathBuf,
}

impl WaitingUi {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let e = Env::new();
        // Exercise the full retry budget without real-time backoff between fake sends.
        e.set_config("send_retry_delay = 3", "send_retry_delay = 0");
        let bin = e.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        for (name, script) in [
            (
                "herdr-app",
                r#"#!/bin/sh
set -eu
cd "$TRK_TEST_UI"
case "$1" in
ls)
    [ "$TRK_TEST_UI_FAILURE" != unavailable ] || exit 1
    if [ "$TRK_TEST_UI_FAILURE" = missing ]; then
        printf '{"spaces":[]}'
    else
        printf '{"spaces":[
          {"id":"unrelated","name":"Reviewed title","tabs":[{"terminals":[{"terminal":"other"}]}]},
          {"id":"origin","name":"%s","tabs":[{"id":"origin-tab","name":"%s","terminals":[{"terminal":"exact-origin"}]}]},
          {"id":"replacement","name":"Replacement","tabs":[{"terminals":[{"terminal":"new-session"}]}]}
        ]}' "$(cat space-name)" "$(cat tab-name)"
    fi
    ;;
do)
    case "$2:$4" in
        tab.rename:origin-tab) target=tab-name ;;
        space.rename:origin) target=space-name ;;
        *) exit 1 ;;
    esac
    [ "$3" = --id ] && [ "$5" = --name ]
    [ "$TRK_TEST_UI_FAILURE" != rename ] || exit 1
    printf '%s' "$6" > "$target"
    printf 'renamed\n' >> renames
    ;;
*) exit 1 ;;
esac
"#,
            ),
            (
                "hc",
                r#"#!/bin/sh
set -eu
case "$1" in
send) printf '%s\n%s\n' "$2" "$3" >> "$TRK_TEST_UI/messages" ;;
attach) printf '%s\n' "$2" >> "$TRK_TEST_UI/attachments" ;;
*) exit 1 ;;
esac
"#,
            ),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(e.dir.path().join("space-name"), "Project").unwrap();
        std::fs::write(e.dir.path().join("tab-name"), "Reviewed title").unwrap();
        Self { e, bin }
    }

    fn claim(&self, id: &str, terminal: &str, _alive: bool) {
        self.claim_at(id, terminal, None);
    }

    fn claim_at(&self, id: &str, terminal: &str, worktree: Option<&Path>) {
        let mut store = trk_core::Store::open(
            &self.e.trk_dir().join("trk.db"),
            trk_core::StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let actor = format!("agent:omp:{id}-{terminal}");
        store
            .write(&actor, false, |c| {
                c.claim(
                    id,
                    trk_core::ops::ClaimOpts {
                        worktree: worktree.map(|path| path.to_string_lossy().into_owned()),
                        host: Some(local_host()),
                        terminal: Some(terminal.into()),
                        launcher: Some("herdr".into()),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .unwrap();
    }

    fn waiting(&self, check: &str, alive: bool) -> String {
        let id = self.e.create(&["Issue title"]);
        self.claim(&id, "exact-origin", alive);
        self.e.wait_gate(&id, check, &[]);
        id
    }

    fn landing(&self) -> String {
        let id = self.e.create(&["Issue title"]);
        let worktree = self.e.trk_dir().join("worktrees").join(&id);
        assert!(
            StdCommand::new("git")
                .current_dir(self.e.repo())
                .args(["worktree", "add", "-q", "-b", &format!("trk/{id}")])
                .arg(&worktree)
                .status()
                .unwrap()
                .success()
        );
        self.claim_at(&id, "exact-origin", Some(&worktree));
        id
    }

    fn cmd(&self) -> Command {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut cmd = self.e.cmd();
        cmd.env("PATH", path)
            .env("TRK_TEST_UI", self.e.dir.path())
            .env("TRK_TEST_UI_FAILURE", "");
        cmd
    }

    fn check(&self, id: &str, failure: &str) -> Value {
        let out = self
            .cmd()
            .env("TRK_TEST_UI_FAILURE", failure)
            .args(["--json", "queue", "run", id])
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{v:#}");
        v["data"]["results"][0].clone()
    }

    fn text(&self, name: &str) -> String {
        let path = self.e.dir.path().join(name);
        if !path.exists() {
            return String::new();
        }
        std::fs::read_to_string(path).unwrap()
    }
}
