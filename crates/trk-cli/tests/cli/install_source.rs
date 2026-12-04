use super::*;

const METADATA: &str = "install-source.json";

fn custom_source(e: &Env) -> PathBuf {
    let source = e.dir.path().join("team-seed");
    std::fs::create_dir_all(source.join("prompts")).unwrap();
    std::fs::copy(e.trk_dir().join("config.toml"), source.join("config.toml")).unwrap();
    std::fs::write(source.join("prompts/custom.md.j2"), "team instructions").unwrap();
    source
}

#[test]
fn successful_setup_records_each_source_without_changing_config_contracts() {
    for args in [
        vec!["install"],
        vec!["install", "--preset", "github"],
        vec!["install", "--minimal"],
        vec!["install", "--from", "../team-seed"],
    ] {
        let e = Env::new();
        let source = custom_source(&e);
        std::fs::remove_dir_all(e.trk_dir()).unwrap();
        let expected = match args.as_slice() {
            [_, "--minimal"] => json!({"kind": "shared"}),
            [_, "--from", _] => json!({"kind": "custom", "path": source.canonicalize().unwrap()}),
            [_, "--preset", name] => {
                json!({"kind": "bundle", "name": "builtin:standard@1", "composition": name})
            }
            _ => json!({"kind": "bundle", "name": "builtin:standard@1", "composition": "local"}),
        };
        let installed = e.ok(&args);
        let status = json!({"status": "available", "source": expected});
        assert_eq!(installed["install_source"], status);
        assert_eq!(e.ok(&["whoami"])["install_source"], status);
        let metadata: Value =
            serde_json::from_slice(&std::fs::read(e.trk_dir().join(METADATA)).unwrap()).unwrap();
        assert_eq!(metadata, json!({"version": 1, "source": expected}));
        let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
        assert!(!String::from_utf8_lossy(&config).contains("install_source"));
        assert_eq!(e.ok(&args)["install_source"], status);
        assert_eq!(
            std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
            config
        );
    }
}

#[test]
fn reinstalls_preserve_provenance_until_successful_explicit_reseeding() {
    let e = Env::new();
    let original = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let installed = e.ok(&["install", "--preset", "github"]);
    assert_eq!(installed["install_source"]["source"]["name"], "local");
    assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), original);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    let forced = e.ok(&["install", "--preset", "github", "--force"]);
    assert_eq!(forced["install_source"]["source"]["name"], "github");
    assert_eq!(
        e.ok(&["whoami"])["install_source"],
        forced["install_source"]
    );
}

#[test]
fn legacy_projects_remain_unknown_and_keep_custom_files() {
    let e = Env::new();
    std::fs::remove_file(e.trk_dir().join(METADATA)).unwrap();
    std::fs::write(e.trk_dir().join("prompts/briefing.md.j2"), "my briefing").unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let unknown = json!({"status": "unknown"});
    assert_eq!(e.ok(&["whoami"])["install_source"], unknown);
    for args in [
        vec!["install"],
        vec!["install", "--preset", "github"],
        vec!["install", "--minimal"],
    ] {
        assert_eq!(e.ok(&args)["install_source"], unknown);
        assert!(!e.trk_dir().join(METADATA).exists());
        assert_eq!(
            std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
            config
        );
        assert_eq!(
            std::fs::read_to_string(e.trk_dir().join("prompts/briefing.md.j2")).unwrap(),
            "my briefing"
        );
    }
    assert_eq!(
        e.ok(&["install", "--force"])["install_source"]["source"]["name"],
        "local"
    );
}

#[test]
fn missing_custom_source_is_unavailable_without_fallback_or_reconstruction() {
    let e = Env::new();
    let source = custom_source(&e);
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    let installed = e.ok(&["install", "--from", "../team-seed"]);
    let recorded = installed["install_source"]["source"].clone();
    let metadata = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    std::fs::write(e.trk_dir().join("prompts/custom.md.j2"), "project edits").unwrap();
    std::fs::remove_dir_all(&source).unwrap();
    let status = e.ok(&["whoami"])["install_source"].clone();
    assert_eq!(status["status"], "unavailable");
    assert_eq!(status["source"], recorded);
    assert!(
        status["reason"]
            .as_str()
            .unwrap()
            .contains("cannot read custom source")
    );
    e.err(&["install", "--from", "../team-seed"], 2, "bad_args");
    assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), metadata);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    assert_eq!(
        std::fs::read_to_string(e.trk_dir().join("prompts/custom.md.j2")).unwrap(),
        "project edits"
    );
    assert!(!e.trk_dir().join("types/change.toml").exists());
    // A file at the recorded directory is also unavailable; restoring the source recovers it.
    std::fs::write(&source, "not a directory").unwrap();
    assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "unavailable");
    std::fs::remove_file(&source).unwrap();
    std::fs::create_dir(&source).unwrap();
    assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "available");
}

#[test]
fn failed_setup_does_not_publish_or_replace_provenance() {
    for existing in [false, true] {
        let e = Env::new();
        let original = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
        if !existing {
            std::fs::remove_dir_all(e.trk_dir()).unwrap();
        }
        std::fs::remove_dir_all(e.repo().join(".agents")).unwrap();
        std::fs::write(e.repo().join(".agents"), "blocks skill installation").unwrap();
        let (code, result) = e.run(&["install", "--preset", "github", "--force"]);
        assert_ne!(code, 0, "{result}");
        assert_eq!(result["ok"], false);
        // This failure is after the config and database were successfully set up.
        assert!(e.trk_dir().join("trk.db").is_file());
        if existing {
            assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), original);
            assert_eq!(
                e.ok(&["whoami"])["install_source"]["source"]["name"],
                "local"
            );
        } else {
            assert!(!e.trk_dir().join(METADATA).exists());
            assert_eq!(
                e.ok(&["whoami"])["install_source"],
                json!({"status": "unknown"})
            );
            // Retrying a partial setup cannot prove where the kept files came from.
            std::fs::remove_file(e.repo().join(".agents")).unwrap();
            assert_eq!(
                e.ok(&["install"])["install_source"],
                json!({"status": "unknown"})
            );
        }
    }
}

#[test]
fn invalid_metadata_is_unavailable_and_never_repaired_by_guessing() {
    let e = Env::new();
    for metadata in [
        "not json".to_owned(),
        json!({"version": 99, "source": {"kind": "shared"}}).to_string(),
        json!({"version": 1, "source": {"kind": "preset", "name": "removed"}}).to_string(),
        json!({"version": 1, "source": {"kind": "custom", "path": "relative"}}).to_string(),
    ] {
        std::fs::write(e.trk_dir().join(METADATA), &metadata).unwrap();
        assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "unavailable");
        assert_eq!(
            e.ok(&["install"])["install_source"]["status"],
            "unavailable"
        );
        assert_eq!(
            std::fs::read_to_string(e.trk_dir().join(METADATA)).unwrap(),
            metadata
        );
    }
}

#[test]
fn custom_sources_cannot_supply_machine_owned_provenance() {
    let e = Env::new();
    let source = custom_source(&e);
    let original = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
    std::fs::write(source.join(METADATA), "untrusted provenance").unwrap();
    for force in [false, true] {
        let mut args = vec!["install", "--from", "../team-seed"];
        if force {
            args.push("--force");
        }
        let error = e.err(&args, 2, "bad_args");
        assert!(error["message"].as_str().unwrap().contains("reserved"));
        assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), original);
        assert!(!e.trk_dir().join("prompts/custom.md.j2").exists());
    }
}
