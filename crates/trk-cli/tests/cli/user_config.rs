use super::*;

fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

fn shared_config(user: &Path) {
    write_file(
        user,
        "config.toml",
        r#"
schema = 2
[user]
email = "shared@example.com"
[claims]
agent_lease = "2h"
[issues]
default_type = "change"
[types.change]
fields = []
[agents.shared]
instructions = ["prompts.instructions"]
tools = { mode = "unrestricted" }
integrations = {}
[prompts.instructions]
source = "file"
path = "prompts/instructions.md.j2"
[workflows.notes]
workspace = "project_root"
deliverable = "notes"
[routes.change]
type = "types.change"
agent = "agents.shared"
workflow = "workflows.notes"
[harnesses.test]
command = "echo"
args = ["{{ briefing }}"]
tool_policy = { unrestricted = [] }
integrations = []
briefing = "arg"
[compute]
default = "compute.test"
[compute.profiles.test]
harness = "harnesses.test"
[views.shared]
query = "state=open"
"#,
    );
    write_file(
        user,
        "prompts/instructions.md.j2",
        "USER INSTRUCTIONS {% include \"prompts/rules.md.j2\" %} base={{ base }}",
    );
    write_file(user, "prompts/rules.md.j2", "USER RULES");
}

fn command_data(mut command: Command, args: &[&str]) -> Value {
    let output = command.arg("--json").args(args).output().unwrap();
    let envelope: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{args:?}: {envelope:#}");
    assert_eq!(envelope["ok"], true, "{envelope:#}");
    envelope["data"].clone()
}

fn pretty(e: &Env, args: &[&str]) -> String {
    let output = e
        .cmd()
        .args(["--format", "pretty", "--no-color"])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn minimal_install_writes_only_project_settings_and_keeps_existing_files() {
    let e = Env::with_install(true);
    let config_path = e.trk_dir().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    let config: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(config["schema"].as_integer(), Some(2));
    assert_eq!(config["user"]["email"].as_str(), Some("alice@example.com"));
    assert_eq!(config["issues"]["prefix"].as_str(), Some("orch"));
    assert_eq!(config["run"]["base"].as_str(), Some("main"));
    assert_eq!(config["run"].as_table().unwrap().len(), 1);
    for directory in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(directory).exists());
    }
    assert!(e.trk_dir().join("trk.db").is_file());
    assert_eq!(e.ok(&["whoami"])["prefix"], "orch");
    assert_eq!(e.ok(&["agent", "list"]), json!([]));
    e.err(&["create", "Minimal project"], 4, "invalid_field");
    shared_config(&e.user_dir());
    assert!(e.create(&["Minimal project"]).starts_with("orch-"));
    let again = e.ok(&["install", "--minimal"]);
    assert_eq!(again["written"], json!([]));
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), text);

    // Minimal installation does not delete existing project-owned resources.
    write_file(&e.trk_dir(), "agents/custom.toml", "name = \"custom\"\n");
    e.ok(&["install", "--minimal", "--force", "--prefix", "local"]);
    assert_eq!(e.ok(&["whoami"])["prefix"], "local");
    assert!(e.trk_dir().join("agents/custom.toml").is_file());
    // The ordinary install remains complete and usable without a user layer.
    std::fs::remove_dir_all(e.user_dir()).unwrap();
    e.ok(&["install", "--force"]);
    for directory in ["types", "prompts"] {
        assert!(!e.trk_dir().join(directory).exists());
    }
    let config: toml::Value =
        toml::from_str(&std::fs::read_to_string(config_path).unwrap()).unwrap();
    assert_eq!(config["use"].as_str(), Some("std.compositions.local"));
    assert_eq!(
        config["imports"]["std"].as_str(),
        Some("builtin:standard@1")
    );
}

#[test]
fn discovery_prefers_explicit_then_xdg_then_home_without_touching_process_environment() {
    let e = Env::new();
    let explicit = e.user_dir();
    let xdg = e.dir.path().join("xdg");
    let home = e.dir.path().join("home");
    for (user, view) in [
        (explicit.clone(), "explicit"),
        (xdg.join("trk"), "xdg"),
        (home.join(".config/trk"), "home"),
    ] {
        write_file(
            &user,
            "config.toml",
            &format!("schema = 2\n[views.{view}]\nquery = \"state=open\"\n"),
        );
    }
    let mut command = e.cmd();
    command.env("XDG_CONFIG_HOME", &xdg);
    assert_eq!(
        command_data(command, &["whoami"])["user_dir"],
        json!(explicit)
    );
    let mut command = e.cmd();
    command.env("XDG_CONFIG_HOME", &xdg);
    assert_eq!(command_data(command, &["list", "@explicit"]), json!([]));

    let mut command = e.cmd();
    command
        .env_remove("TRK_USER_DIR")
        .env("XDG_CONFIG_HOME", &xdg);
    assert_eq!(
        command_data(command, &["whoami"])["user_dir"],
        json!(xdg.join("trk"))
    );
    let mut command = e.cmd();
    command
        .env_remove("TRK_USER_DIR")
        .env("XDG_CONFIG_HOME", &xdg);
    assert_eq!(command_data(command, &["list", "@xdg"]), json!([]));

    let mut command = e.cmd();
    command
        .env_remove("TRK_USER_DIR")
        .env_remove("XDG_CONFIG_HOME");
    assert_eq!(
        command_data(command, &["whoami"])["user_dir"],
        json!(home.join(".config/trk"))
    );
    let mut command = e.cmd();
    command
        .env_remove("TRK_USER_DIR")
        .env_remove("XDG_CONFIG_HOME");
    assert_eq!(command_data(command, &["list", "@home"]), json!([]));

    let absent = e.dir.path().join("absent-user");
    let mut command = e.cmd();
    command
        .env("TRK_USER_DIR", &absent)
        .env("XDG_CONFIG_HOME", &xdg);
    assert_eq!(
        command_data(command, &["whoami"])["user_dir"],
        json!(absent)
    );
    assert!(!absent.exists());
    // An explicit missing directory does not silently use XDG or HOME.
    let output = e
        .cmd()
        .env("TRK_USER_DIR", &absent)
        .env("XDG_CONFIG_HOME", &xdg)
        .args(["--json", "list", "@xdg"])
        .output()
        .unwrap();
    assert!(!output.status.success());
}

#[test]
fn layered_resources_report_origins_in_json_and_real_pretty_output() {
    let e = Env::with_install(true);
    shared_config(&e.user_dir());
    // Includes remain local to the root declaring the prompt.
    write_file(&e.trk_dir(), "prompts/rules.md.j2", "PROJECT RULES");
    let who = e.ok(&["whoami"]);
    assert_eq!(who["user_dir"], json!(e.user_dir()));
    assert!(pretty(&e, &["whoami"]).contains(&e.user_dir().display().to_string()));
    let id = e.create(&["Use shared resources"]);
    let agents = e.ok(&["agent", "list"]);
    assert_eq!(agents.as_array().unwrap().len(), 1);
    let plan = e.ok(&["run", &id, "--dry-run", "--full"]);
    assert_eq!(plan["harness"]["reference"]["identity"]["name"], "test");
    assert!(
        plan["instructions"]
            .as_str()
            .unwrap()
            .contains("USER RULES")
    );
    assert!(
        !plan["instructions"]
            .as_str()
            .unwrap()
            .contains("PROJECT RULES")
    );
    assert!(
        plan.to_string()
            .contains(&e.user_dir().join("config.toml").display().to_string())
    );
    assert_eq!(e.ok(&["show", &id])["claim"], Value::Null);
    e.ok(&["agent", "check"]);
    for args in [
        vec!["agent", "list"],
        vec!["agent", "check"],
        vec!["run", &id, "--dry-run", "--full"],
    ] {
        let output = pretty(&e, &args);
        assert!(
            output.contains(&e.user_dir().join("config.toml").display().to_string()),
            "{output}"
        );
    }
    e.configure(|config| {
        config.insert("agents".into(), toml::from_str(
            "[shared]\ninstructions = ['prompts.instructions']\ntools = { mode = 'unrestricted' }\nintegrations = {}\n"
        ).unwrap());
        config.insert("prompts".into(), toml::from_str(
            "[instructions]\nsource = 'file'\npath = 'prompts/instructions.md.j2'\n"
        ).unwrap());
        config.insert("types".into(), toml::from_str("[change]\nfields = []\n").unwrap());
        config.insert("workflows".into(), toml::from_str(
            "[notes]\nworkspace = 'project_root'\ndeliverable = 'notes'\n"
        ).unwrap());
        config.insert("routes".into(), toml::from_str(
            "[change]\ntype = 'types.change'\nagent = 'agents.shared'\nworkflow = 'workflows.notes'\n"
        ).unwrap());
    });
    write_file(
        &e.trk_dir(),
        "prompts/instructions.md.j2",
        "PROJECT INSTRUCTIONS {% include 'prompts/rules.md.j2' %}",
    );
    let plan = e.ok(&["run", &id, "--dry-run", "--full"]);
    assert!(
        plan["instructions"]
            .as_str()
            .unwrap()
            .contains("PROJECT RULES")
    );
    assert!(
        !plan["instructions"]
            .as_str()
            .unwrap()
            .contains("USER RULES")
    );
    assert!(
        plan.to_string()
            .contains(&e.trk_dir().join("config.toml").display().to_string())
    );
}

#[test]
fn minimal_install_accepts_user_only_types_on_create_and_edit() {
    let e = Env::with_install(true);
    shared_config(&e.user_dir());
    let path = e.user_dir().join("config.toml");
    let mut config = std::fs::read_to_string(&path).unwrap();
    config.push_str("\n[types.personal]\nfields = []\n[routes.personal]\ntype = 'types.personal'\nagent = 'agents.shared'\nworkflow = 'workflows.notes'\n");
    std::fs::write(path, config).unwrap();
    let id = e.create(&["User-only type", "--type", "personal"]);
    assert_eq!(e.ok(&["show", &id, "--verbose"])["type"], "personal");
    let default = e.create(&["Shared default"]);
    e.ok(&["edit", &default, "--type", "personal"]);
    assert_eq!(e.ok(&["show", &default])["type"], "personal");
    let error = e.err(
        &["create", "Unknown type", "--type", "missing"],
        4,
        "invalid_field",
    );
    assert_eq!(error["allowed"], json!(["change", "personal"]));
    e.ok(&["agent", "check"]);
    assert!(!e.trk_dir().join("types").exists());
}

#[test]
fn launched_cli_resolves_the_same_explicit_or_default_user_layer() {
    for explicit in [true, false] {
        let e = Env::with_install(true);
        let xdg = e.dir.path().join("xdg");
        let user = if explicit {
            e.user_dir()
        } else {
            xdg.join("trk")
        };
        shared_config(&user);
        let cli = || {
            let mut command = e.cmd();
            command.env("XDG_CONFIG_HOME", &xdg);
            if !explicit {
                command.env_remove("TRK_USER_DIR");
            }
            command
        };
        let plans = command_data(cli(), &["agent", "list"]);
        let keys = plans[0]["execution"]["environment_keys"]
            .as_array()
            .unwrap();
        assert_eq!(keys.iter().any(|key| key == "TRK_USER_DIR"), explicit);
        let id = command_data(cli(), &["create", "Shared CLI session"])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let captured = e.dir.path().join("launched-show.json");
        let captured_env = e.dir.path().join("launched-env");
        let script = format!(
            "printf '%s\\n' \"$TRK_DIR\" \"$TRK_USER_DIR\" > '{}'; '{}' --json show '{}' --with claims > '{}'",
            captured_env.display(),
            assert_cmd::cargo::cargo_bin("trk").display(),
            id,
            captured.display()
        );
        let path = user.join("config.toml");
        let mut config: toml::Table =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        config["harnesses"]["test"]["command"] = "sh".into();
        config["harnesses"]["test"]["args"] =
            toml::Value::try_from(vec!["-c".to_owned(), script]).unwrap();
        std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
        let result = command_data(cli(), &["run", &id, "--foreground"]);
        assert_eq!(result["exit_code"], 0);
        let task: Value = serde_json::from_slice(&std::fs::read(captured).unwrap()).unwrap();
        assert_eq!(task["ok"], true, "{task:#}");
        let task = &task["data"];
        let shown = command_data(cli(), &["show", &id, "--with", "claims"]);
        assert!(task["routing"].is_object(), "{task:#}");
        assert_eq!(task["routing"], shown["routing"]);
        assert_eq!(task["claim"]["actor"], result["actor"]);
        assert_eq!(task["claim"]["lease_until"], "2026-11-20T12:00:00Z");
        let environment = std::fs::read_to_string(captured_env).unwrap();
        assert_eq!(
            environment,
            format!(
                "{}\n{}\n",
                e.trk_dir().canonicalize().unwrap().display(),
                user.display()
            )
        );
    }
}

#[test]
fn dry_run_reports_only_templates_loaded_by_the_selected_prompt() {
    let e = Env::with_install(true);
    shared_config(&e.user_dir());
    write_file(
        &e.user_dir(),
        "prompts/instructions.md.j2",
        "{% if issue.title == 'Selected' %}{% include 'prompts/selected.j2' %}{% else %}{% include 'prompts/unused.j2' %}{% endif %}",
    );
    write_file(&e.user_dir(), "prompts/selected.j2", "SELECTED USER RULES");
    write_file(&e.user_dir(), "prompts/unused.j2", "UNUSED RULES");
    let id = e.create(&["Selected"]);
    let plan = e.ok(&["run", &id, "--dry-run", "--full"]);
    assert!(
        plan["instructions"]
            .as_str()
            .unwrap()
            .contains("SELECTED USER RULES")
    );
    assert!(
        !plan["instructions"]
            .as_str()
            .unwrap()
            .contains("UNUSED RULES")
    );
    assert!(plan["fragments"].to_string().contains("selected.j2"));
    assert!(!plan["fragments"].to_string().contains("unused.j2"));
}

#[test]
fn minimal_install_inherits_skill_settings_and_normal_install_writes_seed_settings() {
    let e = Env::with_install(true);
    let repo = e.repo().canonicalize().unwrap();
    let config_path = e.trk_dir().join("config.toml");
    for path in ["shared/skills/first", "shared/skills/second"] {
        write_file(
            &e.user_dir(),
            "config.toml",
            &format!("schema = 2\n[skill]\npath = \"{path}\"\nlinks = []\n"),
        );
        let installed = e.ok(&["install", "--minimal"]);
        assert_eq!(installed["skill"]["path"], json!(repo.join(path)));
        assert_eq!(e.ok(&["whoami"])["skill"], "current");
        let project: toml::Table =
            toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        assert!(!project.contains_key("skill"));
    }

    e.ok(&["install", "--force"]);
    let project: toml::Table =
        toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
    assert_eq!(
        project["skill"]["path"].as_str(),
        Some(".agents/skills/trk")
    );
    std::fs::remove_dir_all(e.user_dir()).unwrap();
    assert_eq!(e.ok(&["whoami"])["skill"], "current");
}
