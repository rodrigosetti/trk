use super::*;

const METADATA: &str = "install-source.json";
const MANIFEST: &str =
    "schema = 2\n[exports.compositions]\nlocal = 'compositions.local'\n[compositions.local]\n";

fn custom_source(e: &Env) -> PathBuf {
    let source = e.dir.path().join("team.toml");
    std::fs::write(&source, MANIFEST).unwrap();
    source
}

#[test]
fn successful_setup_records_each_source_without_changing_config_contracts() {
    for args in [
        vec!["install"],
        vec!["install", "--bundle", "github"],
        vec!["install", "--minimal"],
        vec!["install", "--from", "../team.toml"],
    ] {
        let e = Env::new();
        let source = custom_source(&e);
        std::fs::remove_dir_all(e.trk_dir()).unwrap();
        let expected = match args.as_slice() {
            [_, "--minimal"] => json!({"kind": "shared"}),
            [_, "--from", _] => {
                json!({"kind": "manifest", "path": source.canonicalize().unwrap(), "composition": "local"})
            }
            [_, "--bundle", name] => {
                json!({"kind": "bundle", "name": "builtin:standard@1", "composition": name})
            }
            _ => json!({"kind": "bundle", "name": "builtin:standard@1", "composition": "local"}),
        };
        let installed = e.ok(&args);
        let status = json!({"status": "available", "source": expected});
        assert_eq!(installed["install_source"], status);
        assert_eq!(e.ok(&["whoami"])["install_source"], status);
        let display = match expected["kind"].as_str().unwrap() {
            "bundle" => format!(
                "bundle builtin:standard@1 (composition {})",
                expected["composition"].as_str().unwrap()
            ),
            "manifest" => format!(
                "manifest {} (composition local)",
                source.canonicalize().unwrap().display()
            ),
            _ => "shared (--minimal)".to_owned(),
        };
        for command in ["install", "upgrade"] {
            let output = e
                .cmd()
                .args(["--format", "pretty", command])
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            let text = String::from_utf8(output.stdout).unwrap();
            assert!(text.contains(&display), "{command}: {text}");
        }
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
        assert_eq!(std::fs::read_to_string(source).unwrap(), MANIFEST);
    }
}

#[test]
fn reinstalls_preserve_provenance_until_successful_explicit_reseeding() {
    let e = Env::with_install(false);
    let original = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let installed = e.ok(&["install", "--bundle", "github"]);
    assert_eq!(
        installed["install_source"]["source"]["composition"],
        "local"
    );
    assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), original);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    let forced = e.ok(&["install", "--bundle", "github", "--force"]);
    assert_eq!(forced["install_source"]["source"]["composition"], "github");
    assert_eq!(
        e.ok(&["whoami"])["install_source"],
        forced["install_source"]
    );
}

#[test]
fn unknown_provenance_remains_unknown_and_keeps_custom_files() {
    let e = Env::new();
    std::fs::remove_file(e.trk_dir().join(METADATA)).unwrap();
    std::fs::create_dir_all(e.trk_dir().join("prompts")).unwrap();
    std::fs::write(e.trk_dir().join("prompts/briefing.md.j2"), "my briefing").unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    let unknown = json!({"status": "unknown"});
    assert_eq!(e.ok(&["whoami"])["install_source"], unknown);
    for args in [
        vec!["install"],
        vec!["install", "--bundle", "github"],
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
        e.ok(&["install", "--force"])["install_source"]["source"]["composition"],
        "local"
    );
}

#[test]
fn missing_recorded_manifest_is_unavailable_without_fallback_or_reconstruction() {
    let e = Env::with_install(true);
    let source = custom_source(&e);
    // Provenance can outlive its source independently of the active catalog.
    let recorded =
        json!({"kind": "manifest", "path": source.canonicalize().unwrap(), "composition": "local"});
    let metadata = serde_json::to_vec(&json!({"version": 1, "source": recorded})).unwrap();
    std::fs::write(e.trk_dir().join(METADATA), &metadata).unwrap();
    let config = std::fs::read(e.trk_dir().join("config.toml")).unwrap();
    std::fs::remove_file(&source).unwrap();
    let status = e.ok(&["whoami"])["install_source"].clone();
    assert_eq!(status["status"], "unavailable");
    assert_eq!(status["source"], recorded);
    e.err(&["install", "--from", "../team.toml"], 2, "bad_args");
    assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), metadata);
    assert_eq!(
        std::fs::read(e.trk_dir().join("config.toml")).unwrap(),
        config
    );
    for resource in ["agents", "types", "prompts"] {
        assert!(!e.trk_dir().join(resource).exists());
    }
    std::fs::create_dir(&source).unwrap();
    assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "unavailable");
    std::fs::remove_dir(&source).unwrap();
    std::fs::write(source, MANIFEST).unwrap();
    assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "available");
}

#[test]
fn failed_setup_does_not_publish_or_replace_provenance() {
    for existing in [false, true] {
        let e = Env::with_install(false);
        let original = std::fs::read(e.trk_dir().join(METADATA)).unwrap();
        if !existing {
            std::fs::remove_dir_all(e.trk_dir()).unwrap();
        }
        std::fs::remove_dir_all(e.repo().join(".agents")).unwrap();
        std::fs::write(e.repo().join(".agents"), "blocks skill installation").unwrap();
        let (code, result) = e.run(&["install", "--bundle", "github", "--force"]);
        assert_ne!(code, 0, "{result}");
        assert_eq!(result["ok"], false);
        assert!(e.trk_dir().join("trk.db").is_file());
        if existing {
            assert_eq!(std::fs::read(e.trk_dir().join(METADATA)).unwrap(), original);
            assert_eq!(
                e.ok(&["whoami"])["install_source"]["source"]["composition"],
                "local"
            );
        } else {
            assert!(!e.trk_dir().join(METADATA).exists());
            assert_eq!(
                e.ok(&["whoami"])["install_source"],
                json!({"status": "unknown"})
            );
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
        json!({"version": 1, "source": {"kind": "bundle", "name": "removed", "composition": "local"}}).to_string(),
        json!({"version": 1, "source": {"kind": "manifest", "path": "relative", "composition": "local"}}).to_string(),
        json!({"version": 1, "source": {"kind": "preset", "name": "local"}}).to_string(),
        json!({"version": 1, "source": {"kind": "custom", "path": "/old/seed"}}).to_string(),
    ] {
        std::fs::write(e.trk_dir().join(METADATA), &metadata).unwrap();
        assert_eq!(e.ok(&["whoami"])["install_source"]["status"], "unavailable");
        let report = e.ok(&["upgrade"]);
        assert_eq!(report["install_source"]["status"], "unavailable");
        assert!(report["selected_source"].is_null());
        assert_eq!(report["resources"]["status"], "unavailable");
        assert_eq!(e.ok(&["install"])["install_source"]["status"], "unavailable");
        assert_eq!(std::fs::read_to_string(e.trk_dir().join(METADATA)).unwrap(), metadata);
    }
}
