use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Fixture {
    root: PathBuf,
    _dir: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("home")).unwrap();
        let fixture = Self { root, _dir: dir };
        fixture.trk(&fixture.root, &["install"]);
        fixture
    }

    fn command(&self, exe: &str, cwd: &Path) -> Command {
        let mut cmd = Command::new(exe);
        cmd.env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.root.join("home"))
            .env("TMPDIR", &self.root)
            .env("TRK_HOME", self.root.join("tracker"))
            .env("TRK_ACTOR", "human:fixture@example.com")
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(cwd);
        cmd
    }

    fn git(&self, cwd: &Path, args: &[&str]) {
        let output = self
            .command("git", cwd)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.com",
            ])
            .args(args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn init(&self, path: &str, branch: &str) -> PathBuf {
        let path = self.root.join(path);
        fs::create_dir_all(&path).unwrap();
        self.git(&path, &["init", "-q", "-b", branch]);
        self.git(&path, &["commit", "-q", "--allow-empty", "-m", "initial"]);
        path
    }

    fn cli(&self, cwd: &Path) -> Command {
        let mut cmd = self.command(env!("CARGO_BIN_EXE_trk"), cwd);
        cmd.arg("--json");
        cmd
    }

    fn trk(&self, cwd: &Path, args: &[&str]) -> Value {
        data(self.cli(cwd).args(args).output().unwrap())
    }

    fn fail(&self, args: &[&str], code: &str) -> Value {
        let out = self.cli(&self.root).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {out:?}");
        let value = envelope(&out);
        assert_eq!(value["error"]["code"], code, "{args:?}: {value}");
        value["error"].clone()
    }

    fn create(&self, cwd: &Path, selector: &str, title: &str, extra: &[&str]) -> Value {
        let mut cmd = self.cli(cwd);
        change(&mut cmd, selector, title);
        data(cmd.args(extra).output().unwrap())
    }

    fn inventory(&self) -> Value {
        self.trk(&self.root, &["repo", "list"])
    }
}

fn envelope(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn data(output: Output) -> Value {
    let value = envelope(&output);
    assert!(
        output.status.success() && value["ok"] == true,
        "{value}: {output:?}"
    );
    value["data"].clone()
}

fn change(cmd: &mut Command, repo: &str, title: &str) {
    cmd.args([
        "create",
        title,
        "--repo",
        repo,
        "--field",
        "scope=Scope",
        "--field",
        "acceptance_criteria=Evidence",
    ]);
}

#[test]
fn discovery_and_failed_filing_do_not_register_checkouts() {
    let e = Fixture::new();
    let repo = e.init("source", "main");
    fs::write(e.root.join("file"), "plain file").unwrap();
    fs::create_dir(e.root.join("plain")).unwrap();
    e.git(&e.root, &["init", "-q", "--bare", "bare.git"]);
    for (selector, code, message) in [
        ("missing", "not_found", "cannot resolve checkout path"),
        ("plain", "bad_args", "Git could not resolve checkout"),
        ("file", "bad_args", "not a checkout directory"),
        ("bare.git", "bad_args", "bare Git repository"),
        ("source/.git", "bad_args", "not inside a Git worktree"),
    ] {
        let error = e.fail(&["create", "Invalid", "--repo", selector], code);
        assert!(
            error["message"].as_str().unwrap().contains(message),
            "{error}"
        );
    }
    assert_eq!(
        e.trk(&e.root, &["fields", "--repo", "source"])["type"],
        "change"
    );
    assert_eq!(e.trk(&e.root, &["list", "--repo", "source"]), json!([]));
    assert_eq!(e.trk(&e.root, &["ready", "--repo", "source"]), json!([]));
    let preview = e.create(&repo, ".", "Preview", &["--dry-run"]);
    assert_eq!(preview["repository"]["primary_root"], json!(repo));
    let omitted = e.trk(
        &repo,
        &[
            "create",
            "No association",
            "--type",
            "research",
            "--field",
            "question=Why?",
            "--field",
            "scope=Scope",
        ],
    );
    assert!(omitted["repository"].is_null());
    let blocker = omitted["id"].as_str().unwrap();
    e.fail(
        &["create", "Missing answers", "--repo", "source"],
        "invalid_field",
    );
    let mut cmd = e.cli(&e.root);
    change(&mut cmd, "source", "Could not commit dependency graph");
    let out = cmd
        .args(["--blocked-by", blocker, "--blocks", blocker])
        .output()
        .unwrap();
    assert!(!out.status.success(), "{out:?}");
    assert_eq!(envelope(&out)["error"]["code"], "cycle");
    assert_eq!(e.inventory(), json!([]));
    assert_eq!(
        e.trk(&e.root, &["list", "--fields", "id"]),
        json!([{"id": blocker}])
    );
}

#[test]
fn same_physical_checkout_converges_without_collapsing_other_git_repositories() {
    let e = Fixture::new();
    let upstream = e.init("upstream", "main");
    for parent in ["first", "second"] {
        fs::create_dir(e.root.join(parent)).unwrap();
        e.git(
            &e.root.join(parent),
            &["clone", "-q", upstream.to_str().unwrap(), "api"],
        );
    }
    let first = e.root.join("first/api");
    let linked = "../linked worktree\nwith newline";
    e.git(&first, &["worktree", "add", "-q", "--detach", linked]);
    fs::create_dir(first.join("subdir")).unwrap();
    symlink(first.join("subdir"), e.root.join("alias")).unwrap();
    let file = |selector, title| {
        let mut cmd = e.cli(&e.root.join("first"));
        change(&mut cmd, selector, title);
        cmd.stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let a = file("../alias", "Through symlink");
    let b = file("linked worktree\nwith newline", "Through linked worktree");
    let a = data(a.wait_with_output().unwrap());
    let b = data(b.wait_with_output().unwrap());
    assert_eq!(a["repository"], b["repository"]);
    assert_eq!(a["repository"]["primary_root"], json!(first));
    assert_eq!(a["repository"]["git_common_dir"], json!(first.join(".git")));
    assert_eq!(e.inventory(), json!([a["repository"]]));

    let nested = e.init("first/api/nested", "main");
    e.git(
        &first,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            upstream.to_str().unwrap(),
            "module",
        ],
    );
    for (selector, root) in [
        ("second/api", e.root.join("second/api")),
        ("first/api/nested", nested),
        ("first/api/module", first.join("module")),
    ] {
        let item = e.create(&e.root, selector, selector, &["-p", "P0"]);
        assert_ne!(item["repository"]["id"], a["repository"]["id"]);
        assert_eq!(item["repository"]["primary_root"], json!(root));
    }
    e.git(
        &first.join("module"),
        &["worktree", "add", "-q", "--detach", "../../module-worktree"],
    );
    let linked_module = e.create(&e.root, "first/module-worktree", "Linked submodule", &[]);
    assert_eq!(
        linked_module["repository"]["primary_root"],
        json!(first.join("module"))
    );
    let inventory = e.inventory();
    assert_eq!(inventory.as_array().unwrap().len(), 4);
    let pretty = e
        .command(env!("CARGO_BIN_EXE_trk"), &e.root)
        .args(["--format", "pretty", "repo", "list"])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let pretty = String::from_utf8(pretty.stdout).unwrap();
    for path in [first, e.root.join("second/api")] {
        assert!(pretty.contains(path.to_str().unwrap()), "{pretty}");
    }
    let items = e.trk(
        &e.root,
        &["list", "--repo", "alias", "--sort", "title", "--limit", "1"],
    );
    assert_eq!(items[0]["id"], b["id"]);
    assert_eq!(
        e.trk(&e.root, &["ready", "--repo", "alias"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
}

#[test]
fn relocation_requires_identity_and_quiescence_without_retargeting_history() {
    let e = Fixture::new();
    let original = e.init("original", "selected-base");
    let other = e.init("other", "main");
    let issue = e.create(&e.root, "original", "Bound to original", &[]);
    let other_issue = e.create(&e.root, "other", "Other checkout", &[]);
    let id = issue["id"].as_str().unwrap();
    let repo_id = &issue["repository"]["id"];
    assert_eq!(
        e.trk(&other, &["run", id, "--dry-run"])["base"],
        "selected-base"
    );
    e.trk(&e.root, &["claim", id]);
    let moved = e.root.join("moved");
    fs::rename(&original, &moved).unwrap();
    assert_eq!(
        e.trk(&other, &["show", id])["repository"],
        issue["repository"]
    );
    let history = e.trk(&other, &["log", id]);
    assert_eq!(history[0]["payload"]["repository_id"], *repo_id);
    e.trk(
        &other,
        &[
            "dep",
            "add",
            other_issue["id"].as_str().unwrap(),
            "--blocked-by",
            id,
        ],
    );
    assert_eq!(e.inventory().as_array().unwrap().len(), 2);
    let error = e.fail(&["repo", "move", "original", "moved"], "invalid_state");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("live ownership")
    );
    e.trk(&e.root, &["release", id]);
    let error = e.fail(&["run", id, "--dry-run"], "invalid_state");
    assert!(error["hint"].as_str().unwrap().contains("repo move"));
    e.fail(
        &[
            "create",
            "No automatic move",
            "--repo",
            "moved",
            "--field",
            "scope=S",
            "--field",
            "acceptance_criteria=A",
        ],
        "invalid_state",
    );
    let copy = e.init("copy", "main");
    let error = e.fail(&["repo", "move", "original", "copy"], "invalid_state");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("different Git common directory identity")
    );
    fs::rename(&copy, &original).unwrap();
    e.fail(&["run", id, "--dry-run"], "invalid_state");
    fs::rename(&original, &copy).unwrap();

    // A destination path is occupied in the inventory even if the physical
    // repository now at that path really is the source of the move.
    fs::rename(&other, e.root.join("other-away")).unwrap();
    fs::rename(&moved, &other).unwrap();
    let error = e.fail(&["repo", "move", "original", "other"], "invalid_state");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("conflicts with another")
    );
    fs::rename(&other, &moved).unwrap();
    fs::rename(e.root.join("other-away"), &other).unwrap();

    e.trk(&e.root, &["claim", id]);
    e.trk(
        &e.root,
        &["wait", id, "--reason", "Manual wait does not execute"],
    );
    let before = e.trk(&e.root, &["show", id]);
    let moved_record = e.trk(&other, &["repo", "move", "../original", "../moved"]);
    assert_eq!(moved_record["id"], *repo_id);
    assert_eq!(moved_record["primary_root"], json!(moved));
    let after = e.trk(&e.root, &["show", id]);
    assert_eq!(after["repository"], moved_record);
    assert_eq!(after["waiting"], before["waiting"]);
    assert_eq!(after["deps"], before["deps"]);
    assert_eq!(
        e.trk(&e.root, &["log"]).as_array().unwrap().last().unwrap()["payload"]["repository_move"]
            ["id"],
        *repo_id
    );
    let filed_again = e.create(&e.root, "moved", "Same repository at new path", &[]);
    assert_eq!(filed_again["repository"], moved_record);
    assert_eq!(
        e.trk(
            &other,
            &["run", filed_again["id"].as_str().unwrap(), "--dry-run"]
        )["base"],
        "selected-base"
    );
}
