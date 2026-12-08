use super::*;

fn configure(e: &Env, path: &str, links: &[&str]) {
    let file = e.trk_dir().join("config.toml");
    let mut config: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    config.insert(
        "skill".into(),
        toml::Value::try_from(json!({"path": path, "links": links})).unwrap(),
    );
    std::fs::write(file, toml::to_string(&config).unwrap()).unwrap();
    // Remove previous install artifacts so assertions exercise only this config.
    std::fs::remove_dir_all(e.repo().join(".agents/skills/trk")).unwrap();
    std::fs::write(e.repo().join(".git/info/exclude"), "").unwrap();
}

#[test]
fn custom_skill_path_and_extra_links_are_refreshed_and_excluded() {
    let e = Env::new();
    let repo = e.repo().canonicalize().unwrap();
    let path = "custom/skills/issue-tracker";
    let links = [".other/skills/trk", "nested/harness/skills/trk"];
    configure(&e, path, &links);
    assert_eq!(e.ok(&["whoami"])["skill"], "missing");
    let installed = e.ok(&["install"]);
    assert_eq!(installed["skill"]["path"], json!(repo.join(path)));
    let content = std::fs::read_to_string(repo.join(path).join("SKILL.md")).unwrap();
    assert!(content.starts_with("---\nname: trk\n"));
    for (i, link) in links.iter().enumerate() {
        assert!(repo.join(link).is_symlink());
        assert_eq!(
            std::fs::read_to_string(repo.join(link).join("SKILL.md")).unwrap(),
            content
        );
        assert_eq!(installed["skill"]["links"][i]["linked"], true);
        assert_eq!(
            installed["skill"]["links"][i]["path"],
            json!(repo.join(link))
        );
        let out = StdCommand::new("git")
            .current_dir(&repo)
            .args(["check-ignore", link])
            .output()
            .unwrap();
        assert!(out.status.success(), "{link} is not excluded");
    }
    let out = StdCommand::new("git")
        .current_dir(&repo)
        .args(["check-ignore", &format!("{path}/SKILL.md")])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(!repo.join(".agents/skills/trk").exists());
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();
    assert!(!exclude.contains(".agents"));
    assert!(!exclude.contains(".claude"));
    std::fs::write(repo.join(path).join("SKILL.md"), "outdated").unwrap();
    assert_eq!(e.ok(&["whoami"])["skill"], "outdated");
    e.ok(&["install"]);
    assert_eq!(e.ok(&["whoami"])["skill"], "current");
    assert_eq!(
        std::fs::read_to_string(repo.join(links[1]).join("SKILL.md")).unwrap(),
        content
    );
}

#[test]
fn configured_skill_with_no_links_ignores_claude_detection() {
    let e = Env::new();
    configure(&e, "custom/trk", &[]);
    std::fs::create_dir_all(e.repo().join(".claude")).unwrap();
    std::fs::create_dir_all(e.dir.path().join("home/.claude")).unwrap();
    let installed = e.ok(&["install"]);
    assert_eq!(installed["skill"]["links"], json!([]));
    assert!(e.repo().join("custom/trk/SKILL.md").is_file());
    assert!(!e.repo().join(".claude/skills/trk").exists());
    assert!(
        !std::fs::read_to_string(e.repo().join(".git/info/exclude"))
            .unwrap()
            .contains(".claude")
    );
}

#[test]
fn disabled_skill_installs_and_excludes_nothing() {
    let e = Env::new();
    configure(&e, "", &[".claude/skills/trk"]);
    let installed = e.ok(&["install"]);
    assert_eq!(installed["skill"]["state"], "disabled");
    assert_eq!(installed["skill"]["path"], Value::Null);
    assert_eq!(installed["skill"]["links"], json!([]));
    assert_eq!(e.ok(&["whoami"])["skill"], "disabled");
    assert!(!e.repo().join("SKILL.md").exists());
    assert!(!e.repo().join(".claude").exists());
    assert_eq!(
        std::fs::read_to_string(e.repo().join(".git/info/exclude")).unwrap(),
        ""
    );
}

#[test]
fn install_and_run_report_exclude_read_failures_without_losing_user_data() {
    let e = Env::new();
    let id = e.create(&["Exclude failure", "--type", "research"]);
    let exclude = e.repo().join(".git/info/exclude");
    std::fs::remove_file(&exclude).unwrap();
    std::fs::create_dir(&exclude).unwrap();
    let user_data = exclude.join("user-data");
    std::fs::write(&user_data, b"/.claude/\n/.omp/\n").unwrap();
    for args in [vec!["install"], vec!["run", &id, "--print"]] {
        let (code, result) = e.run(&args);
        assert_ne!(code, 0, "{result:#}");
        assert_eq!(result["ok"], false, "{result:#}");
        assert_eq!(std::fs::read(&user_data).unwrap(), b"/.claude/\n/.omp/\n");
    }
    assert!(e.ok(&["show", &id])["claim"].is_null());
}
