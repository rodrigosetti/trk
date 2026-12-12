use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

fn isolated() -> (Env, PathBuf) {
    let e = Env::with_install(true);
    std::fs::remove_file(e.trk_dir().join("config.toml")).unwrap();
    let bin = e.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    for (name, target) in [("git", "/usr/bin/git"), ("sh", "/bin/sh")] {
        symlink(target, bin.join(name)).unwrap();
    }
    (e, bin)
}

fn executable(bin: &Path, name: &str, body: &str) {
    let path = bin.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn install(e: &Env, bin: &Path, args: &[&str]) -> Value {
    let mut command = e.cmd();
    command.env("PATH", bin);
    resume::success(command, args)
}

#[test]
fn install_discovers_only_usable_commands_in_ambient_path_and_cwd() {
    for path in ["blocked:directory", "blocked:directory:bin", "", "~/bin"] {
        let (e, bin) = isolated();
        let root = e.repo();
        std::fs::create_dir_all(root.join("directory/omp")).unwrap();
        std::fs::create_dir(root.join("blocked")).unwrap();
        std::fs::write(root.join("blocked/omp"), "not executable").unwrap();
        let tools = match path {
            "" => root.clone(),
            "~/bin" => root.join("~/bin"),
            _ => root.join("bin"),
        };
        std::fs::create_dir_all(&tools).unwrap();
        executable(&tools, "omp", "exit 91");
        let search =
            std::env::join_paths(std::env::split_paths(path).chain(std::iter::once(bin))).unwrap();
        let mut command = e.cmd();
        command.env("PATH", search);
        let result = resume::success(command, &["install", "--bundle", "local"]);
        let expected = if path == "blocked:directory" {
            json!([])
        } else {
            json!(["omp"])
        };
        assert_eq!(
            result["detected"]["harnesses"], expected,
            "{path}: {result}"
        );
    }
}

pub(super) fn fake_rex(bin: &Path, mode: &str) {
    if mode == "absent" {
        return;
    }
    let endpoint = if mode == "remote" {
        "https://remote.invalid"
    } else {
        "unix:///fixture/rex.sock"
    };
    let identity = json!({
        "api_revision": if mode == "old-api" { 30 } else { 31 },
        "endpoint": endpoint,
        "host_id": "11111111-1111-4111-8111-111111111111",
        "instance_id": "22222222-2222-4222-8222-222222222222",
        "principal": {"kind": "peer", "transport": if mode == "unattested" { "tcp" } else { "unix" }}
    });
    let mut body = format!(
        "printf '%s\\n' \"$*\" >> '{}'\n[ -z \"$REX_SERVER$REX_BLOCK$REX_CLIENT\" ] || exit 92\n",
        bin.join("rex-probes").display()
    );
    if mode == "unavailable" {
        body.push_str("exit 7\n");
    }
    body.push_str(&format!(
        "case \"$*\" in\n*whoami*) printf '%s\\n' '{identity}';;\n"
    ));
    for method in [
        "session.new_window",
        "target.resolve",
        "block.event",
        "block.close",
    ] {
        if mode == "missing-paste" && method == "block.event" {
            body.push_str("*'api describe block.event'*) exit 3;;\n");
            continue;
        }
        let description = json!({
            "name": method, "invoke": {"method": method},
            "input_schema": {"properties": {
                "idempotency_key": {"type": "string"},
                "session_id": {"type": "string"},
                "focus": {"type": ["null", "boolean"]},
                "layout": {"type": ["null", "object"]},
                "initial_windows": {"type": ["null", "array"]}
            }},
            "output_schema": {
                "required": ["window_id", "block_ids", "session_id"],
                "properties": {
                    "session_id": {"type": "string"},
                    "window_id": {"type": "string"},
                    "block_ids": {"type": "array", "items": {"type": "string"}}
                }
            }
        });
        body.push_str(&format!(
            "*'api describe {method}'*) printf '%s\\n' '{description}';;\n"
        ));
    }
    let creators = json!({"creators": [{
        "host_id": "11111111-1111-4111-8111-111111111111",
        "flavors": [{
            "flavor": "com.superlogical.terminal.shell",
            "options_schema": {"properties": {
                "command": {"type": "array", "items": {"type": "string"}},
                "cwd": {"type": "string"}, "env": {"type": "object"},
                "shell": {"type": "string", "enum": ["none"]}
            }}
        }]
    }]});
    body.push_str(&format!(
        "*'api call block_creator.list'*) printf '%s\\n' '{creators}';;\n*) exit 93;;\nesac"
    ));
    executable(bin, "rex", &body);
}

#[test]
fn install_prefers_qualified_local_rex_for_each_native_default() {
    for harness in ["omp", "claude", "codex", "pi"] {
        let (e, bin) = isolated();
        fake_rex(&bin, "qualified");
        executable(&bin, harness, "exit 91");
        executable(&bin, "hc", "[ \"$1\" = ls ]");
        executable(&bin, "tmux", "[ \"$1\" = -V ]");
        let mut command = e.cmd();
        command
            .env("PATH", &bin)
            .env("REX_SERVER", "https://context.invalid")
            .env("REX_BLOCK", "unrelated-block")
            .env("REX_CLIENT", "unrelated-client");
        let result = resume::success(command, &["install"]);
        assert_eq!(
            result["detected"]["launchers"],
            json!(["rex", "hc", "tmux"])
        );
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap())
                .unwrap();
        assert_eq!(config["launcher"]["use"][0].as_str(), Some("rex"));
        assert_eq!(
            config["launcher"]["profiles"]["rex"]["server"].as_str(),
            Some("unix:///fixture/rex.sock")
        );
        for profile in ["herdr", "hc", "tmux"] {
            assert!(config["launcher"]["profiles"].get(profile).is_some());
        }
        let probes = std::fs::read_to_string(bin.join("rex-probes")).unwrap();
        assert!(!probes.contains("api call session."), "{probes}");
    }
}

#[test]
fn install_offers_supported_profiles_without_qualified_rex() {
    for mode in [
        "absent",
        "unavailable",
        "old-api",
        "remote",
        "unattested",
        "missing-paste",
    ] {
        let (e, bin) = isolated();
        fake_rex(&bin, mode);
        executable(&bin, "omp", "exit 91");
        executable(&bin, "hc", "exit 0");
        executable(&bin, "tmux", "exit 0");
        let result = install(&e, &bin, &["install"]);
        assert_eq!(
            result["detected"]["launchers"],
            json!(["hc", "tmux"]),
            "{mode}"
        );
        let config: toml::Value =
            toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap())
                .unwrap();
        assert_eq!(config["launcher"]["use"][0].as_str(), Some("hc"), "{mode}");
        assert!(
            config["launcher"]["profiles"].get("rex").is_none(),
            "{mode}"
        );
    }
}

#[test]
fn install_does_not_prefer_rex_for_an_unsupported_native_harness() {
    let (e, bin) = isolated();
    fake_rex(&bin, "qualified");
    executable(&bin, "opencode", "exit 91");
    executable(&bin, "tmux", "exit 0");
    let result = install(&e, &bin, &["install"]);
    assert_eq!(result["detected"]["launchers"], json!(["tmux"]));
    assert!(!bin.join("rex-probes").exists());
}

#[test]
fn fresh_install_inherits_explicit_launcher_order_and_custom_profiles() {
    for mode in ["absent", "qualified"] {
        for names in [vec!["tmux"], vec!["hc"], vec!["hc", "tmux"], vec![]] {
            let (e, bin) = isolated();
            fake_rex(&bin, mode);
            executable(&bin, "omp", "exit 91");
            let shared = format!(
                "schema = 2\n[launcher]\nuse = {}\n[launcher.profiles.hc]\nstart = [\"sh\", \"-c\", \"printf custom-hc\"]\n[launcher.profiles.tmux]\nstart = [\"sh\", \"-c\", \"printf custom-tmux\"]\n",
                toml::Value::try_from(&names).unwrap()
            );
            std::fs::create_dir_all(e.user_dir()).unwrap();
            std::fs::write(e.user_dir().join("config.toml"), &shared).unwrap();
            install(&e, &bin, &["install"]);
            assert_eq!(
                std::fs::read_to_string(e.user_dir().join("config.toml")).unwrap(),
                shared
            );
            assert!(!bin.join("rex-probes").exists());
            let id = e.create(&[
                "Inherited launcher",
                "--field",
                "scope=Launch once",
                "--field",
                "acceptance_criteria=Retain the selected profile",
            ]);
            let output = e
                .cmd()
                .env("PATH", &bin)
                .args(["run", &id, "--json"])
                .output()
                .unwrap();
            let response: Value = serde_json::from_slice(&output.stdout).unwrap();
            let issue = e.ok(&["show", &id]);
            if let Some(name) = names.first() {
                assert!(output.status.success(), "{response}");
                assert_eq!(response["data"]["launcher"], *name);
                assert_eq!(issue["claim"]["terminal"], format!("custom-{name}"));
            } else {
                assert!(!output.status.success());
                assert_eq!(response["error"]["code"], "config_invalid");
                assert_eq!(issue["state"], "open");
                assert!(issue["claim"].is_null());
            }
        }
    }
}

#[test]
fn install_detects_seed_profiles_in_order_and_warns_for_each_missing_category() {
    let cases: &[(&[&str], &[&str])] = &[
        (
            &["herdr", "hc", "tmux"],
            &["omp", "claude-code", "codex", "opencode", "pi"],
        ),
        (&["tmux"], &["codex", "pi"]),
        (&["tmux"], &["pi"]),
        (&["tmux"], &["claude-code"]),
        (&[], &[]),
        (&[], &["omp"]),
        (&["hc"], &[]),
    ];
    for preset in ["local", "github"] {
        for &(launchers, harnesses) in cases {
            let (e, bin) = isolated();
            // Installed but unusable launchers must not enter the selection.
            executable(&bin, "herdr-app", "printf 'not JSON\\n'");
            executable(&bin, "hc", "exit 7");
            executable(&bin, "tmux", "exit 7");
            for launcher in launchers.iter().rev() {
                let (command, body) = match *launcher {
                    "herdr" => (
                        "herdr-app",
                        "[ \"$1\" = ls ] && printf '{\"spaces\":[]}\\n'",
                    ),
                    "hc" => ("hc", "[ \"$1\" = ls ]"),
                    "tmux" => ("tmux", "[ \"$1\" = -V ]"),
                    _ => unreachable!(),
                };
                executable(&bin, command, body);
            }
            for harness in harnesses.iter().rev() {
                let command = if *harness == "claude-code" {
                    "claude"
                } else {
                    harness
                };
                // Detect the command without starting an agent or needing credentials.
                executable(&bin, command, "exit 91");
            }
            let result = install(&e, &bin, &["install", "--bundle", preset]);
            assert_eq!(result["detected"]["launchers"], json!(launchers));
            assert_eq!(result["detected"]["harnesses"], json!(harnesses));
            let config: toml::Value =
                toml::from_str(&std::fs::read_to_string(e.trk_dir().join("config.toml")).unwrap())
                    .unwrap();
            assert_eq!(
                serde_json::to_value(&config["launcher"]["use"]).unwrap(),
                json!(launchers)
            );
            assert!(config.get("harness").is_none());
            match harnesses.first().copied() {
                Some(harness) => {
                    let (profile, model) = match harness {
                        "omp" => ("std.compute.normal", "openai-codex/gpt-6.2-sol"),
                        "claude-code" => ("std.compute.normal_claude", "claude-sonnet-4-6"),
                        "codex" => ("std.compute.normal_codex", "gpt-6.2-sol"),
                        "pi" => ("std.compute.normal_pi", "openai-codex/gpt-6.2-sol"),
                        _ => unreachable!(),
                    };
                    assert_eq!(config["compute"]["default"].as_str(), Some(profile));
                    let id = e.create(&[
                        "Check installed compute",
                        "--field",
                        "scope=Inspect the generated default",
                        "--field",
                        "acceptance_criteria=Use the detected harness without overrides",
                    ]);
                    let plan = install(&e, &bin, &["run", &id, "--dry-run", "--full"]);
                    assert_eq!(plan["harness"]["reference"]["identity"]["name"], harness);
                    assert_eq!(plan["model"], model);
                    assert_eq!(plan["reasoning"], "medium");
                }
                None => assert!(config.get("compute").is_none()),
            }
            let warnings = result["warnings"].as_array().unwrap();
            for (category, missing) in [
                ("launcher", launchers.is_empty()),
                ("harness", harnesses.is_empty()),
            ] {
                assert_eq!(
                    warnings.iter().any(|w| w
                        .as_str()
                        .unwrap()
                        .contains(&format!("no {category} detected"))),
                    missing,
                    "{result:#}"
                );
            }
        }
    }
}

#[test]
fn install_keeps_existing_preferences_until_forced() {
    let (e, bin) = isolated();
    executable(&bin, "tmux", "exit 0");
    executable(&bin, "claude", "exit 91");
    install(&e, &bin, &["install"]);
    let path = e.trk_dir().join("config.toml");
    let original = std::fs::read(&path).unwrap();
    std::fs::remove_file(bin.join("tmux")).unwrap();
    std::fs::remove_file(bin.join("claude")).unwrap();
    executable(&bin, "hc", "exit 0");
    executable(&bin, "omp", "exit 91");
    fake_rex(&bin, "qualified");
    let kept = install(&e, &bin, &["install"]);
    assert_eq!(std::fs::read(&path).unwrap(), original);
    assert_eq!(kept["differ"], json!([]));
    assert!(kept["detected"].is_null());
    let replaced = install(&e, &bin, &["install", "--force"]);
    assert_eq!(
        replaced["detected"],
        json!({"launchers": ["rex", "hc"], "harnesses": ["omp"]})
    );
    let config: toml::Value = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(config["launcher"]["use"][0].as_str(), Some("rex"));
    assert_eq!(
        config["compute"]["default"].as_str(),
        Some("std.compute.normal")
    );
}

#[test]
fn install_pretty_output_reports_missing_commands_and_recovery() {
    let (e, bin) = isolated();
    let out = e
        .cmd()
        .env("PATH", bin)
        .args(["--format", "pretty", "--no-color", "install"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    for expected in [
        "launchers none detected",
        "harnesses none detected",
        "warning: no launcher detected",
        "warning: no harness detected",
        "[launcher] use",
        "[compute] default",
        "trk run --foreground",
    ] {
        assert!(text.contains(expected), "{text}");
    }
}

#[test]
fn install_landing_warnings_follow_effective_config_and_available_gh() {
    let (e, bin) = isolated();
    let local = install(&e, &bin, &["install", "--bundle", "local"]);
    let warnings = local["warnings"].to_string();
    assert!(warnings.contains("skip verification"), "{warnings}");
    e.set_config("verify = \"\"", "verify = \"true\"");
    let verified = install(&e, &bin, &["install"]);
    assert!(
        !verified["warnings"]
            .to_string()
            .contains("skip verification")
    );
    e.set_config("verify = \"true\"", "verify = \"   \"");
    let blank = install(&e, &bin, &["install"]);
    assert!(blank["warnings"].to_string().contains("skip verification"));
    let github = install(&e, &bin, &["install", "--bundle", "github", "--force"]);
    let warnings = github["warnings"].to_string();
    assert!(warnings.contains("gh auth login"), "{warnings}");
    assert!(warnings.contains("not on PATH"), "{warnings}");
    assert!(!warnings.contains("skip verification"), "{warnings}");
    executable(&bin, "gh", "exit 91");
    let present = install(&e, &bin, &["install", "--bundle", "github"]);
    let warnings = present["warnings"].to_string();
    assert!(warnings.contains("gh auth login"), "{warnings}");
    assert!(!warnings.contains("not on PATH"), "{warnings}");
}
