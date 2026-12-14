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
fn minimal_install_preserves_user_settings_resources_and_issues_on_repeat() {
    let e = Env::with_install(true);
    let config_path = e.trk_dir().join("config.toml");
    let text = std::fs::read_to_string(&config_path).unwrap();
    let config: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(config["schema"].as_integer(), Some(2));
    assert!(!config.contains_key("run"));
    assert!(!config.contains_key("use"));
    assert!(!config.contains_key("imports"));
    for directory in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(directory).exists());
    }
    assert!(e.trk_dir().join("trk.db").is_file());
    assert_eq!(e.ok(&["agent", "list"]), json!([]));
    e.err(&["create", "Minimal home"], 4, "invalid_field");
    let again = e.ok(&["install", "--minimal"]);
    assert_eq!(again["written"], json!([]));
    assert_eq!(std::fs::read_to_string(&config_path).unwrap(), text);

    shared_config(&e.trk_dir());
    let id = e.create(&["Minimal home"]);
    let authored = std::fs::read_to_string(&config_path).unwrap();
    write_file(&e.trk_dir(), "agents/custom.toml", "name = \"custom\"\n");
    for args in [&["install", "--minimal"][..], &["install"]] {
        e.ok(args);
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), authored);
        assert_eq!(e.ok(&["show", &id])["title"], "Minimal home");
        assert!(e.trk_dir().join("agents/custom.toml").is_file());
    }
}

#[test]
fn minimal_install_uses_global_identity_not_checkout_email_or_branch() {
    let e = Env::new();
    let home = e.dir.path().join("fresh");
    let global = e.dir.path().join("gitconfig");
    std::fs::write(&global, "[user]\nemail = global@example.com\n").unwrap();
    assert!(
        StdCommand::new("git")
            .current_dir(e.repo())
            .args(["config", "user.email", "checkout@example.com"])
            .status()
            .unwrap()
            .success()
    );
    let mut cmd = e.cmd();
    cmd.env("TRK_HOME", &home)
        .env_remove("TRK_ACTOR")
        .env("GIT_CONFIG_GLOBAL", global);
    command_data(cmd, &["install", "--minimal"]);
    let config: toml::Table =
        toml::from_str(&std::fs::read_to_string(home.join("config.toml")).unwrap()).unwrap();
    assert_eq!(config["user"]["email"].as_str(), Some("global@example.com"));
    assert!(!config.contains_key("run"));
}

#[test]
fn fresh_install_reports_effective_legacy_settings_without_importing_or_overwriting() {
    let e = Env::new();
    let explicit = e.dir.path().join("old-settings");
    let xdg = e.dir.path().join("xdg");
    let home = e.dir.path().join("home");
    let legacy = [explicit.clone(), xdg.join("trk"), home.join(".config/trk")];
    let settings = "schema = 2\n[views.legacy]\nquery = 'state=open'\n";
    for dir in &legacy {
        write_file(dir, "config.toml", settings);
    }
    let fresh = e.dir.path().join("fresh");
    for (index, dir) in legacy.iter().enumerate() {
        let mut cmd = e.cmd();
        cmd.env("TRK_HOME", &fresh)
            .env_remove("TRK_USER_DIR")
            .env_remove("XDG_CONFIG_HOME");
        if index == 0 {
            cmd.env("TRK_USER_DIR", &explicit);
        }
        if index < 2 {
            cmd.env("XDG_CONFIG_HOME", &xdg);
        }
        cmd.args(["--json", "install"]);
        if index == 1 {
            cmd.arg("--minimal");
        }
        let out = cmd.output().unwrap();
        assert!(!out.status.success());
        let envelope: Value = serde_json::from_slice(&out.stdout).unwrap();
        let error = &envelope["error"];
        assert_eq!(error["code"], "config_invalid", "{error:#}");
        assert!(
            error.to_string().contains(&dir.display().to_string()),
            "{error:#}"
        );
        assert!(error["hint"].as_str().unwrap().contains("TRK_HOME"));
        assert!(!fresh.join("config.toml").exists());
        assert!(!fresh.join("trk.db").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("config.toml")).unwrap(),
            settings
        );
    }
    // An explicit missing legacy source used to mask the XDG and HOME sources.
    let absent = e.dir.path().join("absent");
    let mut cmd = e.cmd();
    cmd.env("TRK_HOME", &fresh)
        .env("TRK_USER_DIR", &absent)
        .env("XDG_CONFIG_HOME", &xdg);
    command_data(cmd, &["install", "--minimal"]);
    assert!(fresh.join("trk.db").is_file());
    assert!(!absent.exists());
}

#[test]
fn complete_home_uses_only_its_own_settings_even_with_legacy_configuration() {
    let e = Env::with_install(true);
    shared_config(&e.trk_dir());
    let explicit = e.dir.path().join("old-settings");
    write_file(
        &explicit,
        "config.toml",
        "schema = 2\n[views.legacy]\nquery = 'state=open'\n",
    );
    let cli = || {
        let mut command = e.cmd();
        command.env("TRK_USER_DIR", &explicit);
        command
    };
    command_data(cli(), &["install"]);
    let who = command_data(cli(), &["whoami"]);
    assert_eq!(who["user_dir"], json!(e.trk_dir().canonicalize().unwrap()));
    assert_eq!(command_data(cli(), &["list", "@shared"]), json!([]));
    let output = cli().args(["--json", "list", "@legacy"]).output().unwrap();
    assert!(!output.status.success());
}

#[test]
fn home_resources_report_origins_in_json_and_real_pretty_output() {
    let e = Env::with_install(true);
    let home = e.trk_dir().canonicalize().unwrap();
    shared_config(&home);
    write_file(&e.repo(), "prompts/rules.md.j2", "PROJECT RULES");
    let who = e.ok(&["whoami"]);
    assert_eq!(who["user_dir"], json!(home));
    assert!(pretty(&e, &["whoami"]).contains(&home.display().to_string()));
    let id = e.create(&["Use shared resources"]);
    let agents = e.ok(&["agent", "list", "--repo", "."]);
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
            .contains(&home.join("config.toml").display().to_string())
    );
    assert_eq!(e.ok(&["show", &id])["claim"], Value::Null);
    e.ok(&["agent", "check", "--repo", "."]);
    for args in [
        vec!["agent", "list", "--repo", "."],
        vec!["agent", "check", "--repo", "."],
        vec!["run", &id, "--dry-run", "--full"],
    ] {
        let output = pretty(&e, &args);
        assert!(
            output.contains(&home.join("config.toml").display().to_string()),
            "{output}"
        );
    }
}

#[test]
fn minimal_install_accepts_user_only_types_on_create_and_edit() {
    let e = Env::with_install(true);
    shared_config(&e.trk_dir());
    let path = e.trk_dir().join("config.toml");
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
    e.ok(&["agent", "check", "--repo", "."]);
    assert!(!e.trk_dir().join("types").exists());
}

#[test]
fn launched_cli_resolves_the_same_absolute_home_after_changing_directory() {
    for relative in [true, false] {
        let e = Env::with_install(true);
        let user = if relative {
            e.trk_dir()
        } else {
            let default = e.dir.path().join("home/.trk");
            std::fs::rename(e.trk_dir(), &default).unwrap();
            default
        };
        let user = user.canonicalize().unwrap();
        shared_config(&user);
        let cli = || {
            let mut command = e.cmd();
            if relative {
                command.env("TRK_HOME", ".trk");
            } else {
                command.env_remove("TRK_HOME");
            }
            command
        };
        let plans = command_data(cli(), &["agent", "list", "--repo", "."]);
        let keys = plans[0]["execution"]["environment_keys"]
            .as_array()
            .unwrap();
        assert!(keys.iter().any(|key| key == "TRK_HOME"));
        assert!(
            !keys
                .iter()
                .any(|key| key == "TRK_DIR" || key == "TRK_USER_DIR")
        );
        let id = command_data(cli(), &["create", "--repo", ".", "Shared CLI session"])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let captured = e.dir.path().join("launched-show.json");
        let captured_env = e.dir.path().join("launched-env");
        let script = format!(
            "printf '%s\\n' \"$TRK_HOME\" \"$TRK_DIR\" > '{}'; cd '{}' && '{}' --json show '{}' --with claims > '{}'",
            captured_env.display(),
            e.dir.path().display(),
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
        assert_eq!(environment, format!("{}\n\n", user.display()));
    }
}

#[test]
fn dry_run_reports_only_templates_loaded_by_the_selected_prompt() {
    let e = Env::with_install(true);
    shared_config(&e.trk_dir());
    write_file(
        &e.trk_dir(),
        "prompts/instructions.md.j2",
        "{% if issue.title == 'Selected' %}{% include 'prompts/selected.j2' %}{% else %}{% include 'prompts/unused.j2' %}{% endif %}",
    );
    write_file(&e.trk_dir(), "prompts/selected.j2", "SELECTED USER RULES");
    write_file(&e.trk_dir(), "prompts/unused.j2", "UNUSED RULES");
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
fn configured_skill_paths_are_relative_to_user_home_not_checkout_or_tracker() {
    let e = Env::with_install(true);
    let home = e.dir.path().join("home").canonicalize().unwrap();
    let config_path = e.trk_dir().join("config.toml");
    for path in ["shared/skills/first", "shared/skills/second"] {
        write_file(
            &e.trk_dir(),
            "config.toml",
            &format!("schema = 2\n[skill]\npath = \"{path}\"\nlinks = []\n"),
        );
        let installed = e.ok(&["install", "--minimal"]);
        assert_eq!(installed["skill"]["path"], json!(home.join(path)));
        assert!(home.join(path).join("SKILL.md").is_file());
        assert!(!e.repo().join(path).exists());
        assert!(!e.trk_dir().join(path).exists());
        assert_eq!(e.ok(&["whoami"])["skill"], "current");
        let settings: toml::Table =
            toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        assert_eq!(settings["skill"]["path"].as_str(), Some(path));
    }
}
