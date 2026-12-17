use super::*;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

struct Package {
    binary: PathBuf,
    skill: PathBuf,
}

impl Package {
    fn new(e: &Env, slot: &str) -> Self {
        let bin = e.dir.path().canonicalize().unwrap().join(slot);
        let skill = bin.join(".trk-package/skill");
        fs::create_dir_all(skill.parent().unwrap()).unwrap();
        let binary = bin.join("trk");
        // Removing a hard-linked package while other tests exec Cargo's trk
        // can trigger a macOS exec security-policy SIGKILL.
        fs::copy(assert_cmd::cargo::cargo_bin("trk"), &binary).unwrap();
        let initial = bin.join(".trk-package/first");
        copy_skill(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../skills/trk"),
            &initial,
        );
        symlink(initial, &skill).unwrap();
        Self { binary, skill }
    }

    fn cli(&self, e: &Env, args: &[&str]) -> Value {
        let template = e.std_cmd();
        let mut cmd = StdCommand::new(&self.binary);
        cmd.current_dir(e.repo());
        for (key, value) in template.get_envs() {
            if let Some(value) = value {
                cmd.env(key, value);
            } else {
                cmd.env_remove(key);
            }
        }
        let out = cmd.arg("--json").args(args).output().unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["ok"], true, "{result:#}");
        result["data"].clone()
    }
}

fn copy_skill(source: &Path, dest: &Path) {
    fs::create_dir_all(dest.join("references")).unwrap();
    fs::copy(source.join("SKILL.md"), dest.join("SKILL.md")).unwrap();
    for entry in fs::read_dir(source.join("references")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(
            entry.path(),
            dest.join("references").join(entry.file_name()),
        )
        .unwrap();
    }
}

fn configure(e: &Env, path: &str, links: &[&str]) {
    let file = e.trk_dir().join("config.toml");
    let mut config: toml::Table = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    config.insert(
        "skill".into(),
        toml::Value::try_from(json!({"path": path, "links": links})).unwrap(),
    );
    std::fs::write(file, toml::to_string(&config).unwrap()).unwrap();
    // Remove previous install artifacts so assertions exercise only this config.
    std::fs::remove_dir_all(e.dir.path().join("home/.agents/skills/trk")).unwrap();
    std::fs::write(e.repo().join(".git/info/exclude"), "").unwrap();
}

#[test]
fn installed_skill_has_all_manuals_and_resolvable_local_links() {
    let e = Env::new();
    let skill = e.dir.path().join("home/.agents/skills/trk");
    let files = [
        ("SKILL.md", include_str!("../../../../skills/trk/SKILL.md")),
        (
            "references/reference.md",
            include_str!("../../../../skills/trk/references/reference.md"),
        ),
        (
            "references/tracking.md",
            include_str!("../../../../skills/trk/references/tracking.md"),
        ),
        (
            "references/waiting.md",
            include_str!("../../../../skills/trk/references/waiting.md"),
        ),
        (
            "references/queue.md",
            include_str!("../../../../skills/trk/references/queue.md"),
        ),
        (
            "references/sessions.md",
            include_str!("../../../../skills/trk/references/sessions.md"),
        ),
        (
            "references/recovery.md",
            include_str!("../../../../skills/trk/references/recovery.md"),
        ),
        (
            "references/installation.md",
            include_str!("../../../../skills/trk/references/installation.md"),
        ),
        (
            "references/configuration.md",
            include_str!("../../../../skills/trk/references/configuration.md"),
        ),
        (
            "references/cleanup.md",
            include_str!("../../../../skills/trk/references/cleanup.md"),
        ),
    ];
    for (relative, expected) in files {
        assert_eq!(
            std::fs::read_to_string(skill.join(relative)).unwrap(),
            expected,
            "{relative}"
        );
    }
    assert_local_markdown_links(&skill);
}

fn assert_local_markdown_links(root: &std::path::Path) {
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            pending.extend(
                std::fs::read_dir(&path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
            continue;
        }
        if path.extension().is_none_or(|extension| extension != "md") {
            continue;
        }
        let text = std::fs::read_to_string(&path).unwrap();
        // Inline links/images and reference definitions both carry destinations.
        let inline = text.split("](").skip(1).map(|tail| {
            tail.split_once(')')
                .unwrap_or_else(|| panic!("unclosed Markdown link in {}", path.display()))
                .0
        });
        let references = text.lines().filter_map(|line| {
            let line = line.trim_start();
            line.starts_with('[')
                .then(|| line.split_once("]:").map(|(_, target)| target.trim()))
                .flatten()
        });
        for destination in inline.chain(references) {
            let target = destination
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(['<', '>']);
            if target.is_empty() || target.starts_with('#') || target.contains(':') {
                continue;
            }
            let target = target.split(['#', '?']).next().unwrap();
            let resolved = path.parent().unwrap().join(target);
            assert!(
                resolved.exists(),
                "{} links to missing local target {target}",
                path.display()
            );
        }
    }
}

#[test]
fn custom_skill_path_and_extra_links_are_shared_outside_git() {
    let e = Env::new();
    let home = e.dir.path().join("home").canonicalize().unwrap();
    let path = "custom/skills/issue-tracker";
    let links = [".other/skills/trk", "nested/harness/skills/trk"];
    configure(&e, path, &links);
    assert_eq!(e.ok(&["whoami"])["skill"], "missing");
    let installed = e.ok(&["install"]);
    assert_eq!(installed["skill"]["path"], json!(home.join(path)));
    let content = std::fs::read_to_string(home.join(path).join("SKILL.md")).unwrap();
    assert!(content.starts_with("---\nname: trk\n"));
    for (i, link) in links.iter().enumerate() {
        assert!(home.join(link).is_symlink());
        assert_eq!(
            std::fs::read_to_string(home.join(link).join("SKILL.md")).unwrap(),
            content
        );
        assert_eq!(installed["skill"]["links"][i]["linked"], true);
        assert_eq!(
            installed["skill"]["links"][i]["path"],
            json!(home.join(link))
        );
        assert!(!e.repo().join(link).exists());
    }
    assert!(!e.repo().join(path).exists());
    assert_eq!(
        std::fs::read(e.repo().join(".git/info/exclude")).unwrap(),
        b""
    );
    std::fs::write(home.join(path).join("SKILL.md"), "custom").unwrap();
    assert_eq!(e.ok(&["whoami"])["skill"], "custom");
    assert_eq!(e.ok(&["install"])["skill"]["state"], "custom");
    assert_eq!(
        std::fs::read_to_string(home.join(links[1]).join("SKILL.md")).unwrap(),
        "custom"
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
    assert!(e.dir.path().join("home/custom/trk/SKILL.md").is_file());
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
fn stale_project_guidance_is_reported_without_touching_checkout_or_excludes() {
    let e = Env::new();
    let local = e.repo().join(".agents/skills/trk");
    std::fs::create_dir_all(&local).unwrap();
    std::fs::write(local.join("SKILL.md"), "legacy TRK_DIR").unwrap();
    let exclude = e.repo().join(".git/info/exclude");
    std::fs::remove_file(&exclude).unwrap();
    std::fs::create_dir(&exclude).unwrap();
    let user_data = exclude.join("user-data");
    std::fs::write(&user_data, b"/.claude/\n/.omp/\n").unwrap();
    let installed = e.ok(&["install"]);
    assert!(
        installed["warnings"]
            .to_string()
            .contains(".agents/skills/trk")
    );
    assert_eq!(
        std::fs::read_to_string(local.join("SKILL.md")).unwrap(),
        "legacy TRK_DIR"
    );
    assert_eq!(std::fs::read(&user_data).unwrap(), b"/.claude/\n/.omp/\n");
}

#[test]
fn packaged_executable_is_independent_of_parallel_cli_processes() {
    use std::os::unix::fs::MetadataExt;

    let e = Env::new();
    let package = Package::new(&e, "bin");
    let built = fs::metadata(assert_cmd::cargo::cargo_bin("trk")).unwrap();
    let packaged = fs::metadata(&package.binary).unwrap();
    assert_ne!((built.dev(), built.ino()), (packaged.dev(), packaged.ino()));
}

#[test]
fn packaged_skill_migrates_exact_copy_and_follows_package_switch() {
    let e = Env::new();
    let a = Package::new(&e, "bin");
    let project = e.dir.path().join("home/.agents/skills/trk");
    assert_eq!(e.ok(&["whoami"])["skill"], "current");
    for _ in 0..2 {
        assert_eq!(a.cli(&e, &["install"])["skill"]["state"], "package");
        assert_eq!(fs::read_link(&project).unwrap(), a.skill);
    }
    assert_eq!(a.cli(&e, &["whoami"])["skill"], "package");

    let pinned = Env::new();
    let pin = Package::new(&pinned, "pin");
    assert_eq!(pin.cli(&pinned, &["install"])["skill"]["state"], "package");
    let pinned_skill = pinned.dir.path().join("home/.agents/skills/trk");
    let cases = [
        ("SKILL.md", "release B skill"),
        ("references/reference.md", "release B manual"),
    ];
    let next = a.skill.with_file_name("next");
    copy_skill(&a.skill, &next);
    for (path, content) in cases {
        fs::write(next.join(path), content).unwrap();
    }
    let pointer = a.skill.with_file_name("pointer");
    symlink(&next, &pointer).unwrap();
    fs::rename(pointer, &a.skill).unwrap();

    // Readers follow the shared user link without re-running setup.
    assert_eq!(fs::read_link(&project).unwrap(), a.skill);
    assert_eq!(fs::read_link(&pinned_skill).unwrap(), pin.skill);
    for (path, content) in cases {
        assert_eq!(fs::read_to_string(project.join(path)).unwrap(), content);
        assert_eq!(
            fs::read(pinned_skill.join(path)).unwrap(),
            fs::read(pin.skill.join(path)).unwrap()
        );
        assert_ne!(
            fs::read_to_string(pinned_skill.join(path)).unwrap(),
            content
        );
    }
    // Invoking version A against B's contents diagnoses the mismatch without
    // reverting the package link or re-copying version A into the user's skill directory.
    assert_eq!(a.cli(&e, &["whoami"])["skill"], "package-outdated");
    assert_eq!(
        a.cli(&e, &["install"])["skill"]["state"],
        "package-outdated"
    );
    fs::remove_file(&a.skill).unwrap();
    assert_eq!(a.cli(&e, &["whoami"])["skill"], "package-missing");
    assert_eq!(a.cli(&e, &["install"])["skill"]["state"], "package-missing");
    assert_eq!(fs::read_link(&project).unwrap(), a.skill);
}

#[test]
fn packaged_skill_and_alias_are_shared_without_copying_into_managed_worktrees() {
    let e = Env::with_install(false);
    let package = Package::new(&e, "bin");
    let path = "custom/skills/trk";
    let alias = ".claude/skills/trk";
    configure(&e, path, &[alias]);
    package.cli(&e, &["install"]);
    let change = e.create(&[
        "Worktree skill",
        "--type",
        "change",
        "--field",
        "scope=Use the shared skill",
        "--field",
        "acceptance_criteria=No working tree copy",
    ]);
    // File from inside the same Git checkout, deliberately omitting --repo.
    let research = e.ok(&[
        "create",
        "Scratch skill",
        "--type",
        "research",
        "--field",
        "question=Where is the skill?",
        "--field",
        "scope=Independent sessions",
    ]);
    for id in [change.as_str(), research["id"].as_str().unwrap()] {
        let spec = package.cli(&e, &["run", id, "--print", "--full"]);
        let cwd = Path::new(spec["workspace"]["cwd"].as_str().unwrap());
        assert!(cwd.is_dir());
        assert_ne!(cwd, e.repo().canonicalize().unwrap());
        if id == change {
            assert_eq!(spec["workspace"]["cwd"], spec["workspace"]["worktree"]);
        } else {
            assert!(spec["issue"]["repository"].is_null());
            assert_eq!(spec["workspace"]["cwd"], spec["identity"]["session_dir"]);
        }
        assert!(!cwd.join(path).exists());
        assert!(!cwd.join(alias).exists());
        assert!(!cwd.join(".agents/skills/trk").exists());
    }
    let home = e.dir.path().join("home").canonicalize().unwrap();
    assert_eq!(fs::read_link(home.join(path)).unwrap(), package.skill);
    assert_eq!(fs::read_link(home.join(alias)).unwrap(), home.join(path));
    assert_local_markdown_links(&home.join(alias));
    assert!(!e.repo().join(path).exists());
}

#[test]
fn packaged_install_and_managed_launch_preserve_custom_and_disabled_paths() {
    let e = Env::new();
    let package = Package::new(&e, "bin");
    let path = "custom/skills/trk";
    let alias = ".claude/skills/trk";
    configure(&e, path, &[alias]);
    e.configure(|cfg| {
        cfg["workflows"].as_table_mut().unwrap().insert(
            "advice".into(),
            toml::from_str("workspace = 'project_root'\ndeliverable = 'notes'").unwrap(),
        );
        cfg["routes"]["research"]["agent"] = "std.agents.researcher".into();
        cfg["routes"]["research"]["workflow"] = "workflows.advice".into();
    });
    let project = e.dir.path().join("home").join(path);
    let project_alias = e.dir.path().join("home").join(alias);
    fs::create_dir_all(project_alias.parent().unwrap()).unwrap();
    let dangling_target = e.repo().join("missing");
    symlink(&dangling_target, &project_alias).unwrap();
    let available = [
        "extra",
        "modified",
        "incomplete",
        "nested-link",
        "custom-link",
        "unknown",
        "disabled",
    ];
    for case in available {
        if project.is_symlink() {
            fs::remove_file(&project).unwrap();
        } else if project.exists() {
            fs::remove_dir_all(&project).unwrap();
        }
        fs::create_dir_all(project.parent().unwrap()).unwrap();
        let assert_preserved: Box<dyn Fn()> = match case {
            "custom-link" => {
                symlink(&dangling_target, &project).unwrap();
                Box::new(|| assert_eq!(fs::read_link(&project).unwrap(), dangling_target))
            }
            "unknown" => {
                fs::create_dir(&project).unwrap();
                fs::write(project.join("private"), b"mine").unwrap();
                Box::new(|| assert_eq!(fs::read(project.join("private")).unwrap(), b"mine"))
            }
            "disabled" => {
                e.configure(|cfg| cfg["skill"]["path"] = "".into());
                Box::new(|| assert!(!project.exists()))
            }
            case => {
                copy_skill(&package.skill, &project);
                let reference = project.join("references/reference.md");
                match case {
                    "extra" => fs::create_dir(project.join("empty")).unwrap(),
                    "modified" => fs::write(&reference, b"mine").unwrap(),
                    "incomplete" => fs::remove_file(&reference).unwrap(),
                    "nested-link" => {
                        fs::remove_file(&reference).unwrap();
                        symlink(package.skill.join("references/reference.md"), &reference).unwrap();
                    }
                    _ => unreachable!(),
                }
                Box::new(move || {
                    assert!(!reference.parent().unwrap().parent().unwrap().is_symlink());
                    match case {
                        "extra" => {
                            assert!(reference.parent().unwrap().with_file_name("empty").is_dir());
                        }
                        "modified" => assert_eq!(fs::read(&reference).unwrap(), b"mine"),
                        "incomplete" => assert!(!reference.exists()),
                        "nested-link" => assert!(reference.is_symlink()),
                        _ => unreachable!(),
                    }
                })
            }
        };
        let state = match case {
            "disabled" => "disabled",
            "custom-link" => "linked",
            _ => "custom",
        };
        assert_eq!(
            package.cli(&e, &["install"])["skill"]["state"],
            state,
            "{case}"
        );
        assert_preserved();
        let id = e.create(&[case, "--type", "research"]);
        let spec = package.cli(&e, &["run", &id, "--print", "--full"]);
        assert_eq!(
            spec["workspace"]["cwd"],
            json!(e.repo().canonicalize().unwrap())
        );
        assert_preserved();
        assert_eq!(fs::read_link(&project_alias).unwrap(), dangling_target);
    }
}
