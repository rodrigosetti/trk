//! Controlled end-to-end execution of the same plans exposed by diagnostics.
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Fixture {
    temp: tempfile::TempDir,
    root: PathBuf,
    id: String,
}
impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("repo");
        std::fs::create_dir_all(&root).unwrap();
        let root = std::fs::canonicalize(root).unwrap();
        for args in [
            vec!["init", "-q", "-b", "main"],
            vec![
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "initial",
            ],
        ] {
            assert!(
                Command::new("git")
                    .current_dir(&root)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let mut fixture = Self {
            temp,
            root,
            id: String::new(),
        };
        fixture.ok(&["install", "--minimal", "--prefix", "test"]);
        fixture.configure(false);
        fixture.id = fixture.ok(&["create", "Original report"])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        // Retained pre-schema-2 issues remain readable and launchable without
        // inventing named answers or supporting a legacy configuration mode.
        rusqlite::Connection::open(fixture.root.join(".trk/trk.db"))
            .unwrap()
            .execute(
                "UPDATE issue SET content = NULL, description = ?1 WHERE id = ?2",
                rusqlite::params!["Literal {{ 7 * 7 }} report", fixture.id],
            )
            .unwrap();
        fixture.ok(&["note", &fixture.id, "Returning-session context"]);
        let script = fixture.temp.path().join("harness.sh");
        std::fs::write(
            &script,
            format!(
                "printf '%s\\n' \"$TRK_ACTOR\" \"$TRK_ISSUE\" \"$PWD\" \"$@\" > '{}'\n",
                fixture.temp.path().join("actual").display()
            ),
        )
        .unwrap();
        fixture.configure(false);
        fixture
    }
    fn command(&self) -> Command {
        let mut cmd = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        cmd.current_dir(&self.root)
            .env_remove("TRK_DIR")
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env("TRK_ACTOR", "human:test@example.com")
            .env("TRK_USER_DIR", self.temp.path().join("user"));
        cmd
    }
    fn invoke(&self, args: &[&str]) -> (bool, Value) {
        let output = self.command().arg("--json").args(args).output().unwrap();
        let value = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{args:?}: {error}: {} {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output.status.success(), value)
    }
    fn ok(&self, args: &[&str]) -> Value {
        let (success, result) = self.invoke(args);
        assert!(success, "{args:?}: {result:#}");
        result["data"].clone()
    }
    fn configure(&self, branch: bool) {
        let script = self.temp.path().join("harness.sh");
        let probe = self.temp.path().join("probes");
        let never = self.temp.path().join("never");
        let config = format!(
            r#"
schema = 2
[issues]
prefix = "test"
default_type = "change"
[skill]
path = ""
[types.change]
fields = []
guidance = ["prompts.kind"]
[types.unused]
fields = ["not_active"]
[exports.types]
unused = "types.unused"
[routes.change]
agent = "agents.worker"
workflow = "workflows.work"
[agents.worker]
instructions = ["prompts.role"]
tools = {{ mode = "unrestricted" }}
[agents.worker.integrations.private]
transport = "stdio"
command = "/bin/sh"
args = ["-c", "touch {}"]
env = {{ TOKEN = "launch-secret-value" }}
[prompts.role]
source = "inline"
text = "ROLE {{{{ agent.name }}}}"
[prompts.kind]
source = "inline"
text = "TYPE {{{{ type.name }}}} {{% if issue.content.kind == 'legacy_description' %}}{{{{ issue.content.text }}}}{{% endif %}}"
[workflows.work]
workspace = "{}"
deliverable = "{}"
{}
[compute]
default = "compute.normal"
[compute.by_difficulty]
small = "compute.light"
standard = "compute.normal"
hard = "compute.deep"
[compute.profiles.normal]
harness = "harnesses.controlled"
model = "original-model"
reasoning = "medium"
[compute.profiles.light]
extends = "compute.normal"
model = "light-model"
reasoning = "low"
[compute.profiles.deep]
extends = "compute.normal"
model = "deep-model"
reasoning = "high"
[harnesses.controlled]
command = "/bin/sh"
args = ["{}", "{{{{ instructions }}}}", "{{{{ briefing }}}}", "{{reasoning_args}}", "{{{{ model }}}}"]
reasoning_args = {{ low = ["--effort", "low"], medium = ["--effort", "medium"], high = ["--effort", "high"] }}
models = {{ "original-model" = ["medium"], "light-model" = ["low"], "deep-model" = ["high"], "explicit-model" = ["low", "medium", "high"] }}
tool_policy = {{ unrestricted = [] }}
integrations = ["stdio"]
briefing = "arg"
[harnesses.compatible]
extends = "harnesses.controlled"
[harnesses.no_reasoning]
extends = "harnesses.controlled"
reasoning_args = {{}}
[harnesses.restricted]
extends = "harnesses.controlled"
tool_policy = {{ none = [] }}
[harnesses.low_only]
extends = "harnesses.controlled"
models = {{ "low-only-model" = ["low"] }}
[launcher]
use = ["missing", "controlled"]
[launcher.profiles.missing]
available = ["/bin/sh", "-c", "printf 'missing\\n' >> '{}'; exit 1"]
start = ["/bin/sh", "-c", "touch {}"]
[launcher.profiles.controlled]
available = ["/bin/sh", "-c", "printf 'controlled\\n' >> '{}'"]
start = ["/bin/sh", "-c", "sh -c \"$1\"; result=$?; printf 'controlled-terminal\\n'; exit \"$result\"", "launch", "{{shell_command}}"]
[run]
verify = "touch {}"
"#,
            never.display(),
            if branch {
                "issue_worktree"
            } else {
                "project_root"
            },
            if branch { "branch" } else { "notes" },
            if branch {
                "[landings.local]\nkind = \"local_merge\"\n[bindings.landing]\n\"workflows.work\" = \"landings.local\""
            } else {
                ""
            },
            script.display(),
            probe.display(),
            never.display(),
            probe.display(),
            never.display()
        );
        std::fs::write(self.root.join(".trk/config.toml"), config).unwrap();
    }
    fn replace(&self, from: &str, to: &str) {
        let path = self.root.join(".trk/config.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(from));
        std::fs::write(path, text.replace(from, to)).unwrap();
    }
}
fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(path: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in std::fs::read_dir(path).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(&path, files);
            } else {
                files.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    let mut output = BTreeMap::new();
    visit(root, &mut output);
    output
}

fn assert_compute(
    plan: &Value,
    difficulty: Option<&str>,
    profile: &str,
    model: &str,
    reasoning: &str,
) {
    assert_eq!(plan["difficulty"], json!(difficulty));
    assert_eq!(plan["issue"]["difficulty"], json!(difficulty));
    assert_eq!(plan["compute"]["reference"]["identity"]["name"], profile);
    assert_eq!(plan["model"], model);
    assert_eq!(plan["reasoning"], reasoning);
    let field = match difficulty {
        Some(difficulty) => json!(["compute", "by_difficulty", difficulty]),
        None => json!(["compute", "default"]),
    };
    assert!(
        plan["provenance"]["compute_selection"]
            .as_array()
            .unwrap()
            .iter()
            .any(|origin| origin["field"] == field),
        "{plan:#}"
    );
    let argv = plan["execution"]["argv"].as_array().unwrap();
    assert!(
        argv.windows(2)
            .any(|args| args == [json!("--effort"), json!(reasoning)])
    );
    assert_eq!(argv.last(), Some(&json!(model)));
}

#[test]
fn dry_run_and_check_never_probe_prepare_or_write_tracker_state() {
    let fixture = Fixture::new();
    let before = files(&fixture.root.join(".trk"));
    let plan = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    assert!(plan.get("run_id").is_none());
    assert!(plan["identity"].get("run_id").is_none());
    fixture.ok(&["agent", "check"]);
    assert_eq!(before, files(&fixture.root.join(".trk")));
    assert!(
        plan["availability"]
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["availability"] == "unresolved")
    );
    assert!(!fixture.temp.path().join("actual").exists());
    assert!(!fixture.temp.path().join("probes").exists());
    assert!(!fixture.temp.path().join("never").exists());
    assert!(fixture.ok(&["show", &fixture.id])["claim"].is_null());
}

#[test]
fn real_launch_uses_compiled_argv_reports_fallback_and_retains_redacted_history() {
    let fixture = Fixture::new();
    let preview = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    let launched = fixture.ok(&["run", &fixture.id]);
    let plan = &launched["plan"];
    assert_eq!(plan["execution"]["argv"], preview["execution"]["argv"]);
    assert_eq!(plan["tools"], preview["tools"]);
    assert_eq!(plan["fragments"], preview["fragments"]);
    assert_eq!(launched["launcher"], "controlled");
    assert_eq!(plan["launchers"][0]["availability"], "unavailable");
    assert_eq!(plan["launchers"][1]["availability"], "available");
    assert_eq!(plan["availability"][0]["availability"], "available");
    assert_eq!(
        std::fs::read_to_string(fixture.temp.path().join("probes")).unwrap(),
        "missing\ncontrolled\n"
    );
    let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
    assert!(actual.starts_with(&format!(
        "{}\n{}\n{}\n",
        launched["actor"].as_str().unwrap(),
        fixture.id,
        fixture.root.display()
    )));
    assert!(actual.ends_with("original-model\n"));
    assert!(actual.contains(preview["instructions"].as_str().unwrap()));
    assert!(actual.contains("Literal {{ 7 * 7 }} report"));
    assert!(actual.contains("Returning-session context"));
    assert!(!fixture.temp.path().join("never").exists());
    let historical = fixture.ok(&["show", &fixture.id, "--verbose", "--with", "claims,events"]);
    assert_eq!(historical["launches"][0]["plan"], *plan);
    assert!(!historical.to_string().contains("launch-secret-value"));
    assert_eq!(historical["claims"][0]["actor"], launched["actor"]);
    assert_eq!(historical["claims"][0]["run_id"], launched["run_id"]);
    assert_eq!(historical["runs"][0]["id"], launched["run_id"]);
    assert_eq!(historical["runs"][0]["branch"], Value::Null);
    assert!(historical["runs"][0]["launch_intent"].as_str().is_some());
    assert_eq!(plan["identity"]["run_id"], launched["run_id"]);
    assert_eq!(plan["run_id"], launched["run_id"]);
    assert_eq!(historical["runs"][0]["outcome"], "session_ended");
    fixture.replace("original-model", "new-model");
    fixture.replace("default_type = \"change\"", "default_type = \"other\"");
    fixture.replace("[types.change]", "[types.other]");
    fixture.replace("[routes.change]", "[routes.other]");
    fixture.ok(&[
        "edit",
        &fixture.id,
        "--title",
        "Unrelated edit after orphaning",
    ]);
    let after = fixture.ok(&["show", &fixture.id, "--verbose", "--with", "claims"]);
    assert_eq!(after["launches"], historical["launches"]);
    assert_eq!(after["content"], historical["content"]);
    assert_eq!(after["title"], "Unrelated edit after orphaning");
    assert!(after["routing"].is_null());
    assert!(
        fixture
            .ok(&["log", &fixture.id])
            .to_string()
            .contains("original-model")
    );
}

#[test]
fn capability_failure_precedes_probes_claims_and_files_for_dry_and_real_launch() {
    let fixture = Fixture::new();
    fixture.replace("mode = \"unrestricted\"", "mode = \"none\"");
    let before = files(&fixture.root.join(".trk"));
    for mode in ["--dry-run", "--foreground", "--print"] {
        let (success, result) = fixture.invoke(&["run", &fixture.id, mode]);
        assert!(!success, "{result:#}");
        assert_eq!(result["error"]["code"], "config_invalid");
    }
    assert_eq!(before, files(&fixture.root.join(".trk")));
    assert!(!fixture.temp.path().join("actual").exists());
    assert!(!fixture.temp.path().join("probes").exists());
}

#[test]
fn print_prepares_the_validated_worktree_without_operational_probes() {
    let fixture = Fixture::new();
    fixture.configure(true);
    let preview = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    let prepared = fixture.ok(&["run", &fixture.id, "--print"]);
    let worktree = Path::new(prepared["workspace"]["worktree"].as_str().unwrap());
    assert!(worktree.join(".git").is_file());
    assert_eq!(preview["workspace"], prepared["workspace"]);
    assert_eq!(prepared["landing_kind"], "local_merge");
    assert!(!fixture.temp.path().join("probes").exists());
    assert!(!fixture.temp.path().join("actual").exists());
    let session = Path::new(prepared["identity"]["session_dir"].as_str().unwrap());
    assert_eq!(
        std::fs::read_to_string(session.join("instructions.md")).unwrap(),
        prepared["instructions"]
    );
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["claim"]["worktree"],
        json!(worktree)
    );
}

#[test]
fn difficulty_and_config_edits_only_change_subsequent_launch_snapshots() {
    let fixture = Fixture::new();
    let mut launches = Vec::new();
    for (difficulty, profile, model, reasoning) in [
        (None, "normal", "original-model", "medium"),
        (Some("standard"), "normal", "original-model", "medium"),
        (Some("small"), "light", "later-model", "low"),
        (Some("hard"), "deep", "deep-model", "high"),
        (None, "normal", "original-model", "medium"),
    ] {
        if let Some(difficulty) = difficulty {
            fixture.ok(&["edit", &fixture.id, "--difficulty", difficulty]);
        } else {
            fixture.ok(&["edit", &fixture.id, "--clear-difficulty"]);
        }
        if difficulty == Some("small") {
            fixture.replace("light-model", "later-model");
        }
        let expected = if launches.is_empty() {
            Value::Null
        } else {
            json!(launches)
        };
        assert_eq!(
            fixture.ok(&["show", &fixture.id, "--verbose"])["launches"],
            expected
        );
        let preview = fixture.ok(&["run", &fixture.id, "--dry-run"]);
        assert_compute(&preview, difficulty, profile, model, reasoning);
        let launched = fixture.ok(&["run", &fixture.id, "--foreground"]);
        assert_compute(&launched["plan"], difficulty, profile, model, reasoning);
        let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
        assert!(actual.ends_with(&format!("--effort\n{reasoning}\n{model}\n")));
        let history = fixture.ok(&["show", &fixture.id, "--verbose", "--with", "claims"]);
        let snapshots = history["launches"].as_array().unwrap();
        assert_eq!(&snapshots[..launches.len()], launches.as_slice());
        let latest = snapshots.last().unwrap();
        assert_eq!(latest["actor"], launched["actor"]);
        assert_eq!(latest["plan"], launched["plan"]);
        assert_eq!(
            latest["plan"]["execution"]["argv"],
            preview["execution"]["argv"]
        );
        assert_eq!(
            latest["plan"]["harness"]["reference"]["identity"]["name"],
            "controlled"
        );
        assert_eq!(
            latest["plan"]["provenance"]["overrides"]["model"],
            Value::Null
        );
        launches.push(latest.clone());
    }
    assert_eq!(launches[0]["plan"]["difficulty"], Value::Null);
    assert_eq!(launches[0]["plan"]["issue"]["difficulty"], Value::Null);
    assert_eq!(launches[1]["plan"]["difficulty"], "standard");
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["difficulty"],
        Value::Null
    );
    assert!(!fixture.temp.path().join("probes").exists());
}

#[test]
fn show_concise_and_verbose_preserve_content_and_distinguish_prepared_from_started() {
    let fixture = Fixture::new();
    fixture.replace("fields = []", "fields = [\"scope\"]");
    fixture.replace("issue.content.text", "issue.content.answers.scope");
    let id = fixture.ok(&[
        "create",
        "Named report",
        "--field",
        "scope=Literal {{ answer }}",
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    fixture.ok(&["note", &id, "Operational context"]);
    let pretty = |verbose: bool| {
        let mut command = fixture.command();
        command.args(["--format", "pretty", "show", &id]);
        if verbose {
            command.arg("--verbose");
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    };
    let check = |count: usize| {
        let concise = fixture.ok(&["show", &id]);
        let verbose = fixture.ok(&["show", &id, "--verbose"]);
        assert_eq!(concise["content"]["answers"], verbose["content"]["answers"]);
        assert_eq!(concise["content"]["fields"], json!(["scope"]));
        assert_eq!(
            concise["content"]["answers"]["scope"],
            "Literal {{ answer }}"
        );
        assert_eq!(concise["state"], verbose["state"]);
        assert_eq!(concise["notes"][0]["body"], "Operational context");
        assert_eq!(concise["claim"], verbose["claim"]);
        assert_eq!(concise["deps"], verbose["deps"]);
        assert!(concise["content"].get("origin").is_none());
        assert!(verbose["content"]["origin"].is_object());
        assert!(concise["routing"].get("selection").is_none());
        assert!(verbose["routing"]["selection"].is_object());
        assert_eq!(concise["routing"]["route"]["agent"], "worker");
        assert_eq!(concise["routing"]["route"]["workflow"], "work");
        assert!(!concise["routing"].to_string().contains("import_chain"));
        assert!(!concise["routing"].to_string().contains("origin"));
        let text = pretty(false);
        let full_text = pretty(true);
        assert!(text.contains("Literal {{ answer }}"));
        assert!(!text.contains("Issue field provenance"));
        assert!(!text.contains("import_chain:"));
        assert!(full_text.contains("Issue field provenance"));
        assert!(!text.contains("launch-secret-value"));
        assert!(!full_text.contains("launch-secret-value"));
        if count == 0 {
            assert!(concise.get("launches").is_none());
            assert!(verbose.get("launches").is_none());
            assert!(!text.contains("Launch history"));
            return;
        }
        let launches = concise["launches"].as_array().unwrap();
        assert_eq!(launches.len(), count);
        assert_eq!(verbose["launches"].as_array().unwrap().len(), count);
        assert_eq!(launches[0]["status"], "prepared");
        for (index, launch) in launches.iter().enumerate() {
            assert!(launch.get("plan").is_none());
            assert!(launch["at"].as_str().is_some());
            assert_eq!(launch["agent"], "worker");
            assert_eq!(launch["model"], "original-model");
            assert_eq!(
                launch["run_id"],
                verbose["launches"][index]["plan"]["run_id"]
            );
            assert!(text.contains(launch["run_id"].as_str().unwrap()));
        }
        assert!(text.contains("prepared · agent worker · model original-model"));
        assert!(!text.contains("execution:"));
        assert!(full_text.contains("execution:"));
        if count > 1 {
            assert_eq!(launches[1]["status"], "started");
            assert!(text.contains("started · agent worker · model original-model"));
        }
    };
    check(0);
    let prepared = fixture.ok(&["run", &id, "--print"]);
    check(1);
    let released = fixture
        .command()
        .env("TRK_ACTOR", prepared["identity"]["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", prepared["run_id"].as_str().unwrap())
        .args(["--json", "release", &id])
        .output()
        .unwrap();
    assert!(
        released.status.success(),
        "{}",
        String::from_utf8_lossy(&released.stdout)
    );
    fixture.ok(&["run", &id]);
    check(2);
    let retained = fixture.ok(&["show", &id, "--verbose"])["launches"].clone();
    fixture.replace("original-model", "changed-model");
    assert_eq!(
        fixture.ok(&["show", &id])["launches"][1]["model"],
        "original-model"
    );
    assert_eq!(
        fixture.ok(&["show", &id, "--verbose"])["launches"],
        retained
    );
    assert!(!retained.to_string().contains("launch-secret-value"));
}

#[test]
fn one_time_prompt_note_is_literal_in_preview_print_and_launch() {
    let fixture = Fixture::new();
    let note = "First line: {{ issue.title }}\nSecond line: {% include \"missing.j2\" %}";
    let preview = fixture.ok(&["run", &fixture.id, note, "--dry-run"]);
    let expected = format!("\n\n## One-time prompt note\n\n{note}");
    assert!(preview["briefing"].as_str().unwrap().ends_with(&expected));
    assert!(
        preview["execution"]["argv"][3]
            .as_str()
            .unwrap()
            .ends_with(&expected)
    );
    let printed = fixture.ok(&["run", &fixture.id, note, "--print"]);
    assert!(printed["briefing"].as_str().unwrap().ends_with(&expected));
    let briefing = printed["briefing"].as_str().unwrap();
    let path = Path::new(printed["identity"]["session_dir"].as_str().unwrap()).join("briefing.md");
    assert_eq!(std::fs::read_to_string(path).unwrap(), briefing);
    assert_eq!(briefing.matches(note).count(), 1);
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn one_time_prompt_note_reaches_schema2_launch_literally() {
    let fixture = Fixture::new();
    let note = "Launch {{ issue.title }}\nLiteral {% include \"missing.j2\" %}";
    let launched = fixture.ok(&["run", &fixture.id, note, "--foreground"]);
    let expected = format!("\n\n## One-time prompt note\n\n{note}");
    let briefing = launched["plan"]["briefing"].as_str().unwrap();
    assert!(briefing.ends_with(&expected));
    assert_eq!(briefing.matches("One-time prompt note").count(), 1);
    assert!(
        launched["plan"]["execution"]["argv"][3]
            .as_str()
            .unwrap()
            .ends_with(&expected)
    );
    let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
    assert!(actual.contains(briefing));
    assert_eq!(actual.matches(note).count(), 1);
    let path = Path::new(
        launched["plan"]["identity"]["session_dir"]
            .as_str()
            .unwrap(),
    )
    .join("briefing.md");
    assert_eq!(std::fs::read_to_string(path).unwrap(), briefing);
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["notes"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn one_time_prompt_note_reaches_schema2_send_literally_once() {
    let fixture = Fixture::new();
    fixture.replace(", \"{{ briefing }}\"", "");
    fixture.replace("briefing = \"arg\"", "briefing = \"send\"");
    fixture.replace(
        "[launcher.profiles.controlled]",
        &format!(
            "[launcher.profiles.controlled]\nsend_delay = 0\nsend = [\"/bin/sh\", \"-c\", \"printf '%s' \\\"$1\\\" > '{}'\", \"send\", \"{{{{text}}}}\"]",
            fixture.temp.path().join("sent").display()
        ),
    );
    let note = "Send {{ issue.title }}\nLiteral {% include \"missing.j2\" %}";
    let launched = fixture.ok(&["run", &fixture.id, note]);
    assert_eq!(launched["briefing_sent"], true);
    let briefing = launched["plan"]["briefing"].as_str().unwrap();
    assert!(briefing.ends_with(&format!("\n\n## One-time prompt note\n\n{note}")));
    let sent = std::fs::read_to_string(fixture.temp.path().join("sent")).unwrap();
    assert!(sent.contains(briefing));
    assert_eq!(sent.matches(note).count(), 1);
    let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
    assert!(!actual.contains(note));
    let path = Path::new(launched["session_dir"].as_str().unwrap()).join("briefing.md");
    assert_eq!(std::fs::read_to_string(path).unwrap(), briefing);
}

#[test]
fn run_without_one_time_note_keeps_briefing_unchanged() {
    let fixture = Fixture::new();
    let plan = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    let note = "Literal {{ issue.title }}\n{% include \"missing.j2\" %}";
    let with_note = fixture.ok(&["run", &fixture.id, note, "--dry-run"]);
    assert_eq!(
        with_note["briefing"].as_str().unwrap(),
        format!(
            "{}\n\n## One-time prompt note\n\n{note}",
            plan["briefing"].as_str().unwrap()
        )
    );
    let printed = fixture.ok(&["run", &fixture.id, "--print"]);
    assert_eq!(printed["briefing"], plan["briefing"]);
    assert_eq!(
        printed["execution"]["argv"][3],
        plan["execution"]["argv"][3]
    );
    let path = Path::new(printed["identity"]["session_dir"].as_str().unwrap()).join("briefing.md");
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        plan["briefing"].as_str().unwrap()
    );
    assert!(
        !plan["briefing"]
            .as_str()
            .unwrap()
            .contains("One-time prompt note")
    );
}
#[test]
fn difficulty_selection_is_independent_of_priority_and_preview_surface() {
    let fixture = Fixture::new();
    for (difficulty, profile, model, reasoning) in [
        ("small", "light", "light-model", "low"),
        ("hard", "deep", "deep-model", "high"),
    ] {
        for priority in ["P0", "P3"] {
            fixture.ok(&[
                "edit",
                &fixture.id,
                "--difficulty",
                difficulty,
                "--priority",
                priority,
            ]);
            let before = files(&fixture.root.join(".trk"));
            let preview = fixture.ok(&["run", &fixture.id, "--dry-run"]);
            let agent = fixture.ok(&["agent", "preview", "agents.worker", "--issue", &fixture.id]);
            for plan in [&preview, &agent] {
                assert_compute(plan, Some(difficulty), profile, model, reasoning);
                assert_eq!(plan["issue"]["priority"], priority);
                assert_eq!(plan["tools"]["mode"], "unrestricted");
                assert_eq!(
                    plan["harness"]["reference"]["identity"]["name"],
                    "controlled"
                );
                assert_eq!(plan["issue_type"], "change");
            }
            assert_eq!(before, files(&fixture.root.join(".trk")));
        }
    }
    assert!(!fixture.temp.path().join("actual").exists());
    assert!(!fixture.temp.path().join("probes").exists());
    assert!(!fixture.temp.path().join("never").exists());
}

#[test]
fn compatible_compute_overrides_are_executed_and_retained_with_authored_difficulty() {
    let fixture = Fixture::new();
    fixture.ok(&["edit", &fixture.id, "--difficulty", "hard"]);
    let baseline = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    for overrides in [
        vec!["--model", "explicit-model"],
        vec![
            "--harness",
            "harnesses.compatible",
            "--model",
            "explicit-model",
        ],
    ] {
        let mut args = vec!["run", &fixture.id, "--dry-run"];
        args.extend_from_slice(&overrides);
        let preview = fixture.ok(&args);
        assert_compute(&preview, Some("hard"), "deep", "explicit-model", "high");
        assert_eq!(preview["tools"], baseline["tools"]);
        assert_eq!(preview["integrations"], baseline["integrations"]);
        assert_eq!(preview["agent"], baseline["agent"]);
        assert_eq!(preview["workflow"], baseline["workflow"]);
        assert_eq!(
            preview["provenance"]["overrides"]["model"],
            "explicit-model"
        );
        let harness = if overrides.len() == 4 {
            "compatible"
        } else {
            "controlled"
        };
        assert_eq!(preview["harness"]["reference"]["identity"]["name"], harness);
        assert_eq!(
            preview["provenance"]["overrides"]["harness"],
            if harness == "compatible" {
                json!("harnesses.compatible")
            } else {
                Value::Null
            }
        );
        args[2] = "--foreground";
        let launched = fixture.ok(&args);
        assert_compute(
            &launched["plan"],
            Some("hard"),
            "deep",
            "explicit-model",
            "high",
        );
        assert_eq!(launched["plan"]["provenance"], preview["provenance"]);
        assert_eq!(
            launched["plan"]["execution"]["argv"],
            preview["execution"]["argv"]
        );
        let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
        assert!(actual.ends_with("--effort\nhigh\nexplicit-model\n"));
        let history = fixture.ok(&["show", &fixture.id, "--verbose"]);
        assert_eq!(
            history["launches"].as_array().unwrap().last().unwrap()["plan"],
            launched["plan"]
        );
    }
    assert!(!fixture.temp.path().join("probes").exists());
    assert!(!fixture.temp.path().join("never").exists());
}

#[test]
fn incompatible_explicit_overrides_fail_before_probes_claims_or_preparation() {
    let fixture = Fixture::new();
    fixture.ok(&["edit", &fixture.id, "--difficulty", "hard"]);
    let before = files(&fixture.root.join(".trk"));
    for overrides in [
        vec!["--model", "unsupported-model"],
        vec!["--harness", "harnesses.no_reasoning"],
        vec!["--harness", "harnesses.restricted"],
        vec![
            "--harness",
            "harnesses.low_only",
            "--model",
            "low-only-model",
        ],
    ] {
        for mode in [
            None,
            Some("--dry-run"),
            Some("--foreground"),
            Some("--print"),
        ] {
            let mut args = vec!["run", &fixture.id];
            args.extend_from_slice(&overrides);
            args.extend(mode);
            let (success, result) = fixture.invoke(&args);
            assert!(!success, "{args:?}: {result:#}");
            assert_eq!(result["error"]["code"], "config_invalid");
        }
    }
    assert_eq!(before, files(&fixture.root.join(".trk")));
    let issue = fixture.ok(&["show", &fixture.id]);
    assert_eq!(issue["state"], "open");
    assert!(issue["claim"].is_null());
    assert!(issue["launches"].is_null());
    assert!(!fixture.temp.path().join("actual").exists());
    assert!(!fixture.temp.path().join("probes").exists());
    assert!(!fixture.temp.path().join("never").exists());
}

#[test]
fn packaged_compositions_keep_unreplaced_difficulty_mappings_and_validate_overrides() {
    let fixture = Fixture::new();
    for composition in ["local", "github"] {
        std::fs::write(
            fixture.root.join(".trk/config.toml"),
            format!(
                "schema = 2\nuse = \"std.compositions.{composition}\"\n\
                 [imports]\nstd = \"builtin:standard@1\"\n\
                 [compute.by_difficulty]\nsmall = \"std.compute.deep\"\n"
            ),
        )
        .unwrap();
        for (difficulty, profile, model, reasoning) in [
            (None, "normal", "openai-codex/gpt-6.1-sol", "medium"),
            (
                Some("standard"),
                "normal",
                "openai-codex/gpt-6.1-sol",
                "medium",
            ),
            (Some("small"), "deep", "openai-codex/gpt-6-astra", "high"),
            (Some("hard"), "deep", "openai-codex/gpt-6-astra", "high"),
        ] {
            if let Some(difficulty) = difficulty {
                fixture.ok(&["edit", &fixture.id, "--difficulty", difficulty]);
            } else {
                fixture.ok(&["edit", &fixture.id, "--clear-difficulty"]);
            }
            let before = files(&fixture.root.join(".trk"));
            let plan = fixture.ok(&["run", &fixture.id, "--dry-run"]);
            assert_eq!(plan["difficulty"], json!(difficulty));
            assert_eq!(plan["issue"]["difficulty"], json!(difficulty));
            assert_eq!(plan["compute"]["reference"]["identity"]["name"], profile);
            assert_eq!(plan["model"], model);
            assert_eq!(plan["reasoning"], reasoning);
            assert_eq!(plan["tools"]["mode"], "unrestricted");
            assert_eq!(
                plan["agent"]["reference"]["identity"]["name"],
                "implementer"
            );
            assert_eq!(
                plan["landing_kind"],
                if composition == "local" {
                    "local_merge"
                } else {
                    "github_pr"
                }
            );
            if difficulty == Some("small") {
                assert!(
                    plan["provenance"]["compute_selection"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|origin| origin["field"]
                            == json!(["compute", "by_difficulty", "small"]))
                );
            }
            let compatible = fixture.ok(&[
                "run",
                &fixture.id,
                "--dry-run",
                "--harness",
                "std.harnesses.codex",
                "--model",
                "gpt-6-astra",
            ]);
            assert_eq!(compatible["difficulty"], json!(difficulty));
            assert_eq!(compatible["reasoning"], reasoning);
            assert_eq!(compatible["tools"], plan["tools"]);
            assert_eq!(
                compatible["harness"]["reference"]["identity"]["name"],
                "codex"
            );
            assert_eq!(
                compatible["provenance"]["overrides"]["model"],
                "gpt-6-astra"
            );
            assert_eq!(before, files(&fixture.root.join(".trk")));
        }
    }
    assert!(!fixture.temp.path().join("actual").exists());
    assert!(!fixture.temp.path().join("probes").exists());
}

#[test]
fn monorepo_launch_keeps_project_relative_cwd_and_repository_worktree_identity() {
    let mut fixture = Fixture::new();
    let project = fixture.root.join("component");
    std::fs::create_dir(&project).unwrap();
    std::fs::rename(fixture.root.join(".trk"), project.join(".trk")).unwrap();
    fixture.root = project;
    fixture.configure(true);
    let preview = fixture.ok(&["run", &fixture.id, "--dry-run"]);
    let worktree = Path::new(preview["workspace"]["worktree"].as_str().unwrap());
    assert_eq!(
        preview["workspace"]["cwd"],
        json!(worktree.join("component"))
    );
    let launched = fixture.ok(&["run", &fixture.id]);
    assert_eq!(launched["worktree"], json!(worktree));
    assert_eq!(launched["plan"]["workspace"], preview["workspace"]);
    let actual = std::fs::read_to_string(fixture.temp.path().join("actual")).unwrap();
    assert!(actual.contains(&format!("\n{}\n", worktree.join("component").display())));
    let history = fixture.ok(&["show", &fixture.id, "--with", "claims"]);
    assert_eq!(history["claims"][0]["worktree"], json!(worktree));
}

#[test]
fn schema2_child_receives_its_durable_run_without_parent_generation() {
    let fixture = Fixture::new();
    fixture.replace("issue.content.text", "issue.title");
    let actual = fixture.temp.path().join("run-identity");
    std::fs::write(
        fixture.temp.path().join("harness.sh"),
        format!(
            "printf '%s\\n%s\\n' \"$TRK_RUN_ID\" \"${{TRK_AUTHORITY_GENERATION-unset}}\" > '{}'\n",
            actual.display()
        ),
    )
    .unwrap();
    let parent = fixture.ok(&["run", &fixture.id, "--print"]);
    let next = fixture.ok(&["create", "Child launch"])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let output = fixture
        .command()
        .env("TRK_ACTOR", parent["identity"]["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", parent["run_id"].as_str().unwrap())
        .env("TRK_AUTHORITY_GENERATION", "1")
        .args(["--json", "run", &next])
        .output()
        .unwrap();
    let launched: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{launched}");
    let run_id = launched["data"]["run_id"].as_str().unwrap();
    assert_ne!(launched["data"]["run_id"], parent["run_id"]);
    assert_eq!(
        std::fs::read_to_string(actual).unwrap(),
        format!("{run_id}\nunset\n")
    );
    assert_eq!(
        fixture.ok(&["show", &fixture.id])["claim"]["run_id"],
        parent["run_id"]
    );
}

#[test]
fn tag_query_is_revalidated_at_schema2_admission_for_manual_and_worker_dispatch() {
    for worker in [false, true] {
        let f = Fixture::new();
        f.replace(
            "[issues]",
            "[tags]\nvisual-proof = 'Inspect the surface'\n[workers.visual]\nquery = '@visual'\nslots = 1\n[views.visual]\nquery = 'tag=visual-proof'\n[issues]",
        );
        f.ok(&["edit", &f.id, "--add-tag", "visual-proof"]);
        let fallback = f.ok(&[
            "create",
            "Not selected",
            "--tag",
            "visual-proof",
            "-p",
            "P3",
        ]);
        let path = f.root.join(".trk/config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config["launcher"]["profiles"]["controlled"]
            .as_table_mut()
            .unwrap()
            .insert(
                "available".into(),
                toml::Value::try_from(vec![
                    assert_cmd::cargo::cargo_bin("trk")
                        .to_string_lossy()
                        .into_owned(),
                    "edit".into(),
                    f.id.clone(),
                    "--remove-tag".into(),
                    "visual-proof".into(),
                    "--json".into(),
                ])
                .unwrap(),
            );
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
        if worker {
            let tick = f.ok(&["worker", "tick", "visual"]);
            assert_eq!(tick["results"][0]["issue"], f.id);
            assert_eq!(tick["results"][0]["status"], "skipped");
            assert_eq!(tick["occupied_after"], 0);
        } else {
            let (success, result) = f.invoke(&["run", "--query", "@visual"]);
            assert!(!success);
            assert_eq!(result["error"]["code"], "invalid_state", "{result:#}");
        }
        for id in [f.id.as_str(), fallback["id"].as_str().unwrap()] {
            assert_eq!(f.ok(&["show", id, "--with", "claims"])["claims"], json!([]));
        }
        assert!(!f.temp.path().join("actual").exists());
    }
}

#[test]
fn final_run_command_is_qualified_before_admission_is_committed() {
    for worker in [false, true] {
        let f = Fixture::new();
        f.replace(
            "command = \"/bin/sh\"\nargs = [",
            "command = \"{% if trk_env.TRK_RUN_ID is defined %}/missing-final-harness{% else %}/bin/sh{% endif %}\"\nargs = [",
        );
        let (success, result) = if worker {
            f.replace(
                "[issues]",
                "[workers.check]\nquery = 'state=open'\nslots = 1\n[issues]",
            );
            f.invoke(&["worker", "tick", "check"])
        } else {
            f.invoke(&["run", &f.id])
        };
        assert!(!success, "{result:#}");
        assert!(result.to_string().contains("config_invalid"), "{result:#}");
        assert!(
            result.to_string().contains("/missing-final-harness"),
            "{result:#}"
        );
        let shown = f.ok(&["show", &f.id, "--verbose", "--with", "claims,events"]);
        assert_eq!(shown["state"], "open");
        assert_eq!(shown["claims"], json!([]));
        assert_eq!(shown["runs"], json!([]));
        assert!(shown["launches"].as_array().is_none_or(Vec::is_empty));
        assert!(!f.root.join(".trk/sessions").exists());
        assert!(!f.temp.path().join("actual").exists());
        if worker {
            assert_eq!(
                f.ok(&["worker", "tick", "check", "--dry-run"])["occupied"],
                0
            );
        }
    }
}

#[test]
fn final_command_and_arguments_are_dispatched_and_snapshotted_together() {
    let f = Fixture::new();
    f.replace(
        "command = \"/bin/sh\"\nargs = [",
        "command = \"{% if trk_env.TRK_RUN_ID is defined %}/bin/sh{% else %}/missing-prospective-harness{% endif %}\"\nargs = [",
    );
    f.replace(
        "{{ model }}",
        "{{ model }}:{{ trk_env.TRK_RUN_ID | default('prospective') }}",
    );
    let launched = f.ok(&["run", &f.id]);
    let plan = &launched["plan"];
    let final_arg = format!("original-model:{}", launched["run_id"].as_str().unwrap());
    assert_eq!(plan["execution"]["argv"][0], "/bin/sh");
    assert_eq!(
        plan["execution"]["argv"].as_array().unwrap().last(),
        Some(&json!("original-model:[redacted]"))
    );
    assert_eq!(plan["availability"][0]["availability"], "available");
    assert!(
        std::fs::read_to_string(f.temp.path().join("actual"))
            .unwrap()
            .ends_with(&format!("{final_arg}\n"))
    );
    let shown = f.ok(&["show", &f.id, "--verbose", "--with", "claims,events"]);
    assert_eq!(shown["launches"][0]["plan"], *plan);
    assert!(!shown.to_string().contains("launch-secret-value"));
}

#[test]
fn final_executable_lookup_uses_launch_path_and_cwd() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let executable = f.root.join("final-harness");
    std::fs::write(&executable, "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    f.replace(
        "command = \"/bin/sh\"\nargs = [",
        "command = \"{% if trk_env.TRK_RUN_ID is defined %}final-harness{% else %}/missing-prospective-harness{% endif %}\"\nargs = [",
    );
    let output = f
        .command()
        .env("PATH", format!(".:{}", std::env::var("PATH").unwrap()))
        .args(["--json", "run", &f.id])
        .output()
        .unwrap();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{result:#}");
    assert_eq!(result["data"]["plan"]["workspace"]["cwd"], json!(f.root));
    assert_eq!(
        result["data"]["plan"]["execution"]["argv"][0],
        "final-harness"
    );
    assert_eq!(
        result["data"]["plan"]["availability"][0]["availability"],
        "available"
    );
    assert!(
        std::fs::read_to_string(f.temp.path().join("actual"))
            .unwrap()
            .contains(&format!("\n{}\n", f.root.display()))
    );
}

#[test]
fn identity_dependent_missing_commands_are_probe_free_in_preview_and_print() {
    let f = Fixture::new();
    f.replace(
        "command = \"/bin/sh\"\nargs = [",
        "command = \"{% if trk_env.TRK_RUN_ID is defined %}/missing-final-harness{% else %}/missing-prospective-harness{% endif %}\"\nargs = [",
    );
    let before = files(&f.root.join(".trk"));
    let preview = f.ok(&["run", &f.id, "--dry-run"]);
    assert_eq!(
        preview["execution"]["argv"][0],
        "/missing-prospective-harness"
    );
    assert_eq!(before, files(&f.root.join(".trk")));
    let prepared = f.ok(&["run", &f.id, "--print"]);
    assert_eq!(prepared["execution"]["argv"][0], "/missing-final-harness");
    for plan in [&preview, &prepared] {
        assert!(
            plan["availability"]
                .as_array()
                .unwrap()
                .iter()
                .all(|entry| entry["availability"] == "unresolved")
        );
    }
    assert!(!f.temp.path().join("probes").exists());
    assert!(!f.temp.path().join("actual").exists());
    let shown = f.ok(&["show", &f.id, "--verbose", "--with", "claims,events"]);
    assert_eq!(shown["launches"][0]["plan"], prepared);
}

#[test]
fn final_render_failure_rolls_back_claim_run_and_snapshot() {
    let f = Fixture::new();
    f.replace(
        "[harnesses.controlled]",
        "[harnesses.controlled]\nargs_json = \"{% if trk_env.TRK_RUN_ID is defined %}invalid-json{% else %}[]{% endif %}\"",
    );
    let (success, error) = f.invoke(&["run", &f.id]);
    assert!(!success);
    assert_eq!(error["error"]["code"], "config_invalid");
    assert!(
        error["error"]["message"]
            .as_str()
            .unwrap()
            .contains("args_json")
    );
    let shown = f.ok(&["show", &f.id, "--verbose", "--with", "claims,events"]);
    assert_eq!(shown["state"], "open");
    assert_eq!(shown["claims"], json!([]));
    assert_eq!(shown["runs"], json!([]));
    assert!(shown["launches"].as_array().is_none_or(Vec::is_empty));
    assert!(!f.root.join(".trk/sessions").exists());
    assert!(!f.temp.path().join("actual").exists());
}
