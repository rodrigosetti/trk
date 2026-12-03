use std::path::Path;

use trk_core::config::{ConfigDir, UserConfig};
use trk_core::error::Code;

fn config(root: &Path, text: &str) {
    std::fs::create_dir_all(root).unwrap();
    std::fs::write(root.join("config.toml"), text).unwrap();
}

#[test]
fn layers_merge_keys_recursively_and_replace_arrays() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let user = dir.path().join("user");
    config(
        &user,
        r#"
[user]
email = "global@example.com"
[issues]
prefix = "global"
[queue]
interval = "2m"
gc = false
[harness]
prefer = ["omp", "codex"]
[harness.omp]
command = "omp"
args = ["--global", "discard"]
model = "global-model"
env = { SHARED = "user", USER_ONLY = "yes" }
builtin_tools = { read-only = ["--readonly"], none = ["--none"] }
[views.mine]
query = "state=open"
fields = ["id", "title"]
sort = "priority"
[views.global]
query = "state=waiting"
"#,
    );
    config(
        &project,
        r#"
[user]
email = "project@example.com"
[issues]
prefix = "project"
[queue]
timeout = "1m"
[harness]
prefer = ["codex"]
[harness.omp]
args = ["--project"]
env = { SHARED = "project" }
builtin_tools = { read-only = [] }
[views.mine]
fields = ["id"]
"#,
    );
    let merged = ConfigDir::with_user_dir(project, Some(user))
        .user_config()
        .unwrap();
    assert_eq!(merged.user.email.as_deref(), Some("project@example.com"));
    assert_eq!(merged.issues.prefix, "project");
    assert_eq!(merged.check.interval, "2m");
    assert_eq!(merged.check.timeout, "1m");
    assert!(!merged.check.gc);
    assert_eq!(merged.check.gc_grace, "1h");
    assert_eq!(
        merged.harness["prefer"],
        toml::Value::try_from(vec!["codex"]).unwrap()
    );
    let omp = &merged.harness["omp"];
    assert_eq!(omp["command"].as_str(), Some("omp"));
    assert_eq!(omp["model"].as_str(), Some("global-model"));
    assert_eq!(
        omp["args"],
        toml::Value::try_from(vec!["--project"]).unwrap()
    );
    assert_eq!(omp["env"]["SHARED"].as_str(), Some("project"));
    assert_eq!(omp["env"]["USER_ONLY"].as_str(), Some("yes"));
    assert!(
        omp["builtin_tools"]["read-only"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        omp["builtin_tools"]["none"],
        toml::Value::try_from(vec!["--none"]).unwrap()
    );
    assert_eq!(merged.views["mine"].query, "state=open");
    assert_eq!(merged.views["mine"].fields.as_deref().unwrap(), ["id"]);
    assert_eq!(merged.views["mine"].sort.as_deref(), Some("priority"));
    assert_eq!(merged.views["global"].query, "state=waiting");
}

#[test]
fn project_can_inherit_identity_and_prefix_without_changing_other_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let user = dir.path().join("user");
    config(
        &user,
        "[user]\nemail = 'global@example.com'\n[issues]\nprefix = 'global'\n",
    );
    config(&project, "[run]\nverify = 'cargo test'\n");
    let merged = ConfigDir::with_user_dir(project, Some(user))
        .user_config()
        .unwrap();
    assert_eq!(merged.user.email.as_deref(), Some("global@example.com"));
    assert_eq!(merged.issues.prefix, "global");
    assert_eq!(merged.run.verify, "cargo test");
    assert_eq!(
        merged.claims.agent_lease,
        UserConfig::default().claims.agent_lease
    );
}

#[test]
fn missing_user_directory_preserves_complete_project_config() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let text = trk_core::seed::CONFIG_TOML
        .replace("{{EMAIL_LINE}}", "email = 'project@example.com'")
        .replace("{{PREFIX}}", "project")
        .replace("{{LANDING}}", "'merge'")
        .replace("{{BASE}}", "'main'");
    config(&project, &text);
    let expected: UserConfig = toml::from_str(&text).unwrap();
    let absent = ConfigDir::with_user_dir(&project, Some(dir.path().join("absent")))
        .user_config()
        .unwrap();
    let disabled = ConfigDir::with_user_dir(&project, None)
        .user_config()
        .unwrap();
    assert_eq!(
        serde_json::to_value(&absent).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&disabled).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
}

#[test]
fn user_resources_do_not_install_a_project_implicitly() {
    let dir = tempfile::tempdir().unwrap();
    let user = dir.path().join("user");
    config(&user, "[issues]\nprefix = 'global'\n");
    let error = ConfigDir::with_user_dir(dir.path().join("project"), Some(user))
        .user_config()
        .unwrap_err();
    assert_eq!(error.code(), Code::NotInstalled);
}

#[test]
fn chat_resume_can_be_disabled_in_user_config_and_overridden_by_project() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let user = dir.path().join("user");
    config(&user, "[wait]\nchat_resume = false\n");
    config(&project, "");
    let cfg = ConfigDir::with_user_dir(&project, Some(user));
    assert!(!cfg.user_config().unwrap().wait.chat_resume);
    config(&project, "[wait]\nchat_resume = true\n");
    assert!(cfg.user_config().unwrap().wait.chat_resume);
}

#[test]
fn malformed_user_config_is_not_silently_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let user = dir.path().join("user");
    config(&project, "[issues]\nprefix = 'project'\n");
    config(&user, "not valid TOML");
    let error = ConfigDir::with_user_dir(project, Some(user.clone()))
        .user_config()
        .unwrap_err();
    assert_eq!(error.code(), Code::ConfigInvalid);
    assert!(
        error
            .to_string()
            .contains(&user.join("config.toml").display().to_string())
    );
}

#[test]
fn queue_and_run_settings_serialize_only_canonical_keys() {
    let config: UserConfig = toml::from_str(
        "[queue]\ninterval = '2m'\ntimeout = '3m'\nmax_wakes = 0\ngc = false\ngc_grace = '2h'\n[run]\nverify = 'cargo test'\n",
    )
    .unwrap();
    assert_eq!(config.check.interval, "2m");
    assert_eq!(config.check.timeout, "3m");
    assert_eq!(config.check.max_wakes, 0);
    assert!(!config.check.gc);
    assert_eq!(config.check.gc_grace, "2h");
    assert_eq!(config.run.verify, "cargo test");
    let value = serde_json::to_value(&config).unwrap();
    assert!(value.get("check").is_none());
    assert!(value["queue"].get("verify").is_none());
    assert_eq!(value["queue"]["interval"], "2m");
    assert_eq!(value["run"]["verify"], "cargo test");
}

#[test]
fn removed_check_config_is_rejected_even_when_queue_is_present() {
    let legacy = "[check]\ninterval = '2m'\nverify = 'cargo test'\n";
    assert!(toml::from_str::<UserConfig>(legacy).is_err());
    for legacy_in_user in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let user = dir.path().join("user");
        let canonical = "[queue]\ninterval = '1m'\n[run]\nverify = 'canonical'\n";
        config(&user, if legacy_in_user { legacy } else { canonical });
        config(&project, if legacy_in_user { canonical } else { legacy });
        let error = ConfigDir::with_user_dir(project, Some(user))
            .user_config()
            .unwrap_err();
        assert_eq!(error.code(), Code::ConfigInvalid);
        let trk_core::error::Error::Coded(coded) = error else {
            panic!("expected a coded configuration error");
        };
        let hint = coded.hint.unwrap();
        assert!(hint.contains("[queue]"), "{hint}");
        assert!(hint.contains("[run]"), "{hint}");
    }
}

#[test]
fn workers_are_project_only_and_cannot_inherit_partial_definitions() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    let user = dir.path().join("user");
    config(
        &user,
        "[workers.shared]\nquery = 'type=bug'\nslots = 4\n[workers.invalid]\nslots = 0\n",
    );
    let cfg = ConfigDir::with_user_dir(project, Some(user));
    assert!(cfg.parse_user_config("").unwrap().workers.is_empty());
    assert!(
        cfg.parse_user_config("[workers.shared]\nquery = 'type=change'\n")
            .is_err()
    );
    let resolved = cfg
        .parse_user_config("[workers.shared]\nquery = 'type=change'\nslots = 2\n")
        .unwrap();
    assert_eq!(resolved.workers.len(), 1);
    assert_eq!(resolved.workers["shared"].query, "type=change");
    assert_eq!(resolved.workers["shared"].slots.get(), 2);
    for definition in [
        "[workers.a]\nquery = 'type=bug'\nslots = 0\n",
        "[workers.a]\nquery = 'type=bug'\nslots = -1\n",
        "[workers.a]\nslots = 1\n",
    ] {
        assert_eq!(
            cfg.parse_user_config(definition).unwrap_err().code(),
            Code::ConfigInvalid
        );
    }
}
