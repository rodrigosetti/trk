use super::*;
use std::os::unix::fs::symlink;

fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    let out = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    out.stdout
}

struct WorktreeEnv {
    e: Env,
    root: PathBuf,
    launcher: PathBuf,
}

impl WorktreeEnv {
    fn new() -> Self {
        let e = Env::new();
        let root = e.trk_dir().join("worktrees");
        let launcher = e.dir.path().join("launcher-called");
        let fixture = Self { e, root, launcher };
        fixture.configure();
        for (name, content) in [
            ("staged.txt", "committed staged baseline\n"),
            ("unstaged.txt", "committed unstaged baseline\n"),
            (".gitignore", "ignored.txt\n.trk/\n"),
        ] {
            std::fs::write(fixture.e.repo().join(name), content).unwrap();
        }
        git(
            &fixture.e.repo(),
            &["add", "staged.txt", "unstaged.txt", ".gitignore"],
        );
        git(
            &fixture.e.repo(),
            &[
                "-c",
                "user.email=t@e.st",
                "-c",
                "user.name=t",
                "commit",
                "-q",
                "-m",
                "tracked worktree contents",
            ],
        );
        fixture
    }

    fn configure(&self) {
        self.e.configure(|config| {
            config["run"].as_table_mut().unwrap().insert(
                "worktrees".into(), toml::Value::String(self.root.to_str().unwrap().into()),
            );
            config.insert("launcher".into(), toml::Value::try_from(json!({
                "use": ["fixture"],
                "profiles": {"fixture": {
                    "start": ["sh", "-c", "printf '%s' \"$2\" > \"$1\"", "trk-launch", self.launcher, "{cwd}"]
                }}
            })).unwrap());
            config["harnesses"].as_table_mut().unwrap().insert(
                "omp".into(),
                toml::Value::try_from(json!({
                    "command": "sh", "args": ["-c", "exit 0"],
                    "tool_policy": {"unrestricted": []}, "integrations": [], "briefing": "arg"
                })).unwrap(),
            );
            config.insert("compute".into(), toml::Value::try_from(json!({
                "default": "compute.test", "profiles": {"test": {"harness": "harnesses.omp"}}
            })).unwrap());
        });
    }

    fn target(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    fn add(&self, path: &Path, branch: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        git(
            &self.e.repo(),
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                branch,
                path.to_str().unwrap(),
            ],
        );
    }

    fn registrations(&self) -> (Vec<u8>, Vec<u8>) {
        (
            git(&self.e.repo(), &["worktree", "list", "--porcelain", "-z"]),
            git(&self.e.repo(), &["show-ref", "--head"]),
        )
    }

    fn assert_unlaunched(&self, id: &str) {
        let issue = self.e.ok(&["show", id]);
        assert_eq!(issue["state"], "open");
        assert!(issue["claim"].is_null(), "{issue:#}");
        assert_eq!(self.e.ok(&["sessions"]), json!([]));
        let sessions = self.e.trk_dir().join("sessions");
        assert!(
            !sessions.exists() || std::fs::read_dir(sessions).unwrap().next().is_none(),
            "validation created session files"
        );
        assert!(!self.launcher.exists(), "validation invoked the launcher");
    }

    fn conflicts(&self, id: &str, dirty_paths: &[&Path]) -> Vec<Value> {
        let registrations = self.registrations();
        let contents: Vec<_> = dirty_paths.iter().map(|p| DirtySnapshot::read(p)).collect();
        let target_existed = self.target(id).exists();
        let mut errors = Vec::new();
        for preview in [true, false] {
            let mut args = vec!["run", id, "--harness", "harnesses.omp"];
            if preview {
                args.push("--dry-run");
            }
            errors.push(self.e.err(&args, 4, "invalid_state"));
            self.assert_unlaunched(id);
            assert_eq!(self.registrations(), registrations);
            assert_eq!(self.target(id).exists(), target_existed);
            for (path, before) in dirty_paths.iter().zip(&contents) {
                assert_eq!(&DirtySnapshot::read(path), before, "{}", path.display());
            }
        }
        errors
    }

    fn reuse(&self, id: &str, checkout: &Path) {
        let before = DirtySnapshot::read(checkout);
        let registrations = self.registrations();
        let preview = self
            .e
            .ok(&["run", id, "--harness", "harnesses.omp", "--dry-run"]);
        assert_eq!(
            std::fs::canonicalize(preview["workspace"]["worktree"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(checkout).unwrap()
        );
        self.assert_unlaunched(id);
        assert_eq!(DirtySnapshot::read(checkout), before);
        assert_eq!(self.registrations(), registrations);

        let launched = self.e.ok(&["run", id, "--harness", "harnesses.omp"]);
        assert_eq!(
            std::fs::canonicalize(launched["worktree"].as_str().unwrap()).unwrap(),
            std::fs::canonicalize(checkout).unwrap()
        );
        assert_eq!(
            std::fs::canonicalize(std::fs::read_to_string(&self.launcher).unwrap()).unwrap(),
            std::fs::canonicalize(checkout).unwrap()
        );
        let issue = self.e.ok(&["show", id]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["claim"]["worktree"], launched["worktree"]);
        assert_eq!(self.e.ok(&["sessions"])[0]["issue"], id);
        assert_eq!(DirtySnapshot::read(checkout), before);
        assert_eq!(self.registrations(), registrations);
    }
}

fn dirty(checkout: &Path) {
    std::fs::write(checkout.join("staged.txt"), b"staged changes\n").unwrap();
    git(checkout, &["add", "staged.txt"]);
    // The same file also has an unstaged change, so preserving only its contents
    // while rebuilding the index would still lose user work.
    std::fs::write(checkout.join("staged.txt"), b"staged plus unstaged\n").unwrap();
    std::fs::write(checkout.join("unstaged.txt"), b"unstaged changes\n").unwrap();
    std::fs::write(checkout.join("untracked.txt"), b"untracked\0bytes\n").unwrap();
    std::fs::write(checkout.join("ignored.txt"), b"ignored\0bytes\n").unwrap();
}

#[derive(Debug, PartialEq, Eq)]
struct DirtySnapshot {
    files: Vec<Vec<u8>>,
    index: Vec<u8>,
    staged: Vec<u8>,
    unstaged: Vec<u8>,
    status: Vec<u8>,
}

impl DirtySnapshot {
    fn read(checkout: &Path) -> Self {
        Self {
            files: ["staged.txt", "unstaged.txt", "untracked.txt", "ignored.txt"]
                .iter()
                .map(|name| std::fs::read(checkout.join(name)).unwrap())
                .collect(),
            index: git(checkout, &["ls-files", "--stage", "-z"]),
            staged: git(checkout, &["diff", "--cached", "--binary"]),
            unstaged: git(checkout, &["diff", "--binary"]),
            status: git(
                checkout,
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            ),
        }
    }
}

fn error_text(error: &Value) -> String {
    format!(
        "{} {}",
        error["message"].as_str().unwrap(),
        error["hint"].as_str().unwrap_or("")
    )
}

fn assert_paths(error: &Value, paths: &[&Path]) {
    let text = error_text(error);
    for path in paths {
        assert!(text.contains(path.to_str().unwrap()), "{text}");
    }
}

#[test]
fn dirty_matching_worktree_is_reused_without_losing_any_user_data() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Reuse dirty issue checkout"]);
    let target = f.target(&id);
    f.add(&target, &format!("trk/{id}"));
    dirty(&target);
    f.reuse(&id, &target);
}

#[test]
fn dirty_external_issue_checkout_is_a_read_only_conflict_with_move_guidance() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Issue already checked out elsewhere"]);
    let external = f.e.dir.path().join("external checkout with spaces");
    f.add(&external, &format!("trk/{id}"));
    dirty(&external);
    for error in f.conflicts(&id, &[&external]) {
        assert_paths(&error, &[&external, &f.target(&id)]);
        let hint = error["hint"].as_str().unwrap().to_lowercase();
        assert!(hint.contains("git worktree move"), "{hint}");
        assert!(hint.contains("in use"), "{hint}");
    }
}

#[test]
fn missing_registered_issue_checkouts_are_not_recreated_or_given_live_move_advice() {
    for external in [false, true] {
        let f = WorktreeEnv::new();
        let id = f.e.create(&["Missing registered issue checkout"]);
        let registered = if external {
            f.e.dir.path().join("missing external checkout")
        } else {
            f.target(&id)
        };
        f.add(&registered, &format!("trk/{id}"));
        std::fs::remove_dir_all(&registered).unwrap();
        for error in f.conflicts(&id, &[]) {
            assert_paths(&error, &[&registered, &f.target(&id)]);
            let text = error_text(&error).to_lowercase();
            assert!(
                ["missing", "stale", "no longer exists", "does not exist"]
                    .iter()
                    .any(|word| text.contains(word)),
                "{text}"
            );
            assert!(!text.contains("git worktree move"), "{text}");
        }
        assert!(!registered.exists());
    }
}

#[test]
fn configured_checkout_on_another_branch_is_not_reused_or_modified() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Wrong branch at configured path"]);
    let target = f.target(&id);
    f.add(&target, "unrelated-branch");
    dirty(&target);
    for error in f.conflicts(&id, &[&target]) {
        assert_paths(&error, &[&target]);
        let text = error_text(&error);
        assert!(text.contains("unrelated-branch"), "{text}");
        assert!(text.contains(&id), "{text}");
    }
}

#[test]
fn unrelated_repository_at_configured_path_is_never_adopted() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Unrelated repository at configured path"]);
    let target = f.target(&id);
    std::fs::create_dir_all(&target).unwrap();
    git(&target, &["init", "-q", "-b", &id]);
    for name in ["staged.txt", "unstaged.txt"] {
        std::fs::write(target.join(name), "unrelated repository baseline\n").unwrap();
    }
    std::fs::write(target.join(".gitignore"), "ignored.txt\n").unwrap();
    git(&target, &["add", "."]);
    git(
        &target,
        &[
            "-c",
            "user.email=t@e.st",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "-m",
            "unrelated",
        ],
    );
    dirty(&target);
    let registrations = git(&target, &["worktree", "list", "--porcelain", "-z"]);
    for error in f.conflicts(&id, &[&target]) {
        assert_paths(&error, &[&target]);
    }
    assert_eq!(
        git(&target, &["worktree", "list", "--porcelain", "-z"]),
        registrations
    );
}

#[test]
fn registered_target_replaced_by_an_unrelated_linked_checkout_is_not_reused() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Replaced registered checkout"]);
    let target = f.target(&id);
    f.add(&target, &format!("trk/{id}"));
    dirty(&target);
    let saved = f.e.dir.path().join("saved original checkout");
    std::fs::rename(&target, &saved).unwrap();
    let original = DirtySnapshot::read(&saved);

    let other = f.e.dir.path().join("other repository");
    std::fs::create_dir(&other).unwrap();
    git(&other, &["init", "-q", "-b", "main"]);
    for name in ["staged.txt", "unstaged.txt", ".gitignore"] {
        std::fs::copy(saved.join(name), other.join(name)).unwrap();
    }
    git(&other, &["add", "."]);
    git(
        &other,
        &[
            "-c",
            "user.email=t@e.st",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "-m",
            "unrelated",
        ],
    );
    git(
        &other,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &format!("trk/{id}"),
            target.to_str().unwrap(),
        ],
    );
    dirty(&target);
    assert!(target.join(".git").is_file());
    let other_registrations = git(&other, &["worktree", "list", "--porcelain", "-z"]);
    for error in f.conflicts(&id, &[&target]) {
        assert_paths(&error, &[&target]);
    }
    assert_eq!(DirtySnapshot::read(&saved), original);
    assert_eq!(
        git(&other, &["worktree", "list", "--porcelain", "-z"]),
        other_registrations
    );
}

#[test]
fn primary_checkout_is_not_reusable_even_through_a_matching_branch_symlink() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Primary checkout alias"]);
    git(&f.e.repo(), &["checkout", "-q", "-b", &format!("trk/{id}")]);
    dirty(&f.e.repo());
    let target = f.target(&id);
    std::fs::create_dir_all(&f.root).unwrap();
    symlink(f.e.repo(), &target).unwrap();
    for error in f.conflicts(&id, &[&f.e.repo()]) {
        assert_paths(&error, &[&target]);
        assert!(error_text(&error).to_lowercase().contains("primary"));
    }
    assert_eq!(std::fs::read_link(&target).unwrap(), f.e.repo());
}

#[test]
fn linked_checkout_identity_survives_spaces_and_symlink_aliases() {
    for alias_parent in [true, false] {
        let mut f = WorktreeEnv::new();
        let id = f.e.create(&["Aliased configured checkout"]);
        let physical_root = f.e.dir.path().join("physical worktrees with spaces");
        let physical = physical_root.join(&id);
        f.add(&physical, &format!("trk/{id}"));
        dirty(&physical);
        f.root = f.e.dir.path().join("configured alias with spaces");
        if alias_parent {
            symlink(&physical_root, &f.root).unwrap();
        } else {
            std::fs::create_dir_all(&f.root).unwrap();
            symlink(&physical, f.target(&id)).unwrap();
        }
        f.configure();
        f.reuse(&id, &physical);
        assert_eq!(
            std::fs::canonicalize(f.target(&id)).unwrap(),
            std::fs::canonicalize(physical).unwrap()
        );
    }
}

#[test]
fn absent_configured_target_beneath_a_symlink_is_available_for_creation() {
    let mut f = WorktreeEnv::new();
    let id = f.e.create(&["Create behind worktree root alias"]);
    let physical_root = f.e.dir.path().join("physical root with spaces");
    std::fs::create_dir_all(&physical_root).unwrap();
    f.root = f.e.dir.path().join("configured root alias");
    symlink(&physical_root, &f.root).unwrap();
    f.configure();
    let registrations = f.registrations();
    f.e.ok(&["run", &id, "--harness", "harnesses.omp", "--dry-run"]);
    f.assert_unlaunched(&id);
    assert_eq!(f.registrations(), registrations);
    assert!(!physical_root.join(&id).exists());

    let launched = f.e.ok(&["run", &id, "--harness", "harnesses.omp"]);
    let checkout = physical_root.join(&id);
    assert_eq!(
        std::fs::canonicalize(launched["worktree"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(&checkout).unwrap()
    );
    assert_eq!(
        git(&checkout, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/trk/{id}\n").as_bytes()
    );
    assert_eq!(
        std::fs::canonicalize(std::fs::read_to_string(&f.launcher).unwrap()).unwrap(),
        std::fs::canonicalize(checkout).unwrap()
    );
    assert!(
        std::fs::symlink_metadata(&f.root)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn issue_branch_in_primary_checkout_is_not_movable_worktree_conflict() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Issue branch checked out in primary"]);
    git(&f.e.repo(), &["checkout", "-q", "-b", &format!("trk/{id}")]);
    dirty(&f.e.repo());
    for error in f.conflicts(&id, &[&f.e.repo()]) {
        assert_paths(&error, &[&f.e.repo(), &f.target(&id)]);
        let text = error_text(&error).to_lowercase();
        assert!(text.contains("primary"), "{text}");
        assert!(!text.contains("git worktree move"), "{text}");
    }
}

#[test]
fn non_git_projects_preview_and_print_in_the_session_without_worktrees() {
    let f = WorktreeEnv::new();
    let id = f.e.create(&["Run without Git metadata"]);
    std::fs::remove_dir_all(f.e.repo().join(".git")).unwrap();
    let error = f.e.err(&["run", &id, "--dry-run"], 4, "invalid_state");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("recorded checkout")
    );
    f.assert_unlaunched(&id);
    f.e.configure(|config| {
        config["types"]["change"]
            .as_table_mut()
            .unwrap()
            .insert("repository".into(), "optional".into());
        config["workflows"].as_table_mut().unwrap().insert(
            "fixture".into(),
            toml::Value::try_from(json!({
                "workspace": "session_directory", "deliverable": "notes"
            }))
            .unwrap(),
        );
        config["bindings"]["landing"]
            .as_table_mut()
            .unwrap()
            .remove("workflows.fixture");
    });
    let issue = f.e.ok(&["create", "Unassociated"]);
    let id = issue["id"].as_str().unwrap().to_string();
    let preview = f.e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.omp",
        "--dry-run",
        "--full",
    ]);
    assert!(preview["workspace"]["worktree"].is_null());
    assert_eq!(
        preview["workspace"]["cwd"],
        preview["identity"]["session_dir"]
    );
    f.assert_unlaunched(&id);
    assert!(!f.root.exists());

    let printed = f.e.ok(&[
        "run",
        &id,
        "--harness",
        "harnesses.omp",
        "--print",
        "--full",
    ]);
    assert!(printed["workspace"]["worktree"].is_null());
    assert_eq!(
        printed["workspace"]["cwd"],
        printed["identity"]["session_dir"]
    );
    let session = Path::new(printed["identity"]["session_dir"].as_str().unwrap());
    assert!(
        session.starts_with(
            std::fs::canonicalize(f.e.trk_dir())
                .unwrap()
                .join("sessions")
        )
    );
    for name in ["briefing.md", "instructions.md", "mcp.json"] {
        assert!(session.join(name).is_file(), "{name}");
    }
    let issue = f.e.ok(&["show", &id]);
    assert_eq!(issue["state"], "claimed");
    assert!(issue["claim"]["worktree"].is_null());
    assert_eq!(f.e.ok(&["sessions"])[0]["issue"], id);
    assert!(!f.root.exists());
    assert!(!f.launcher.exists());
}
