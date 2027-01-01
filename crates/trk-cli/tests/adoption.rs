//! Real Git, installation, launch admission and wait admission. No network or live launcher.
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "fixture setup and command assertions"
)]

use serde_json::{Value, json};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

mod support;

const URL: &str = "https://github.com/owner/repo/pull/42";
const BRANCH: &str = "feature/existing";
const HUMAN: &str = "human:operator@example.invalid";

struct Fixture {
    dir: support::FixtureDir,
    repo: PathBuf,
    id: String,
    pr: Value,
}

fn script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

fn response(command: &mut Command, ok: bool) -> Value {
    let out = command.output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.success(), ok, "{command:?}: {text} {stderr}");
    let value: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{command:?}: {text} {stderr}: {e}"));
    assert_eq!(value["ok"], ok, "{value}");
    value[if ok { "data" } else { "error" }].clone()
}

impl Fixture {
    fn new(composition: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .canonicalize()
            .unwrap();
        let dir = support::FixtureDir::new(tempfile::tempdir_in(root).unwrap());
        let repo = dir.path().join("project");
        fs::create_dir(&repo).unwrap();
        let mut f = Self {
            dir,
            repo,
            id: String::new(),
            pr: Value::Null,
        };
        f.git(&["init", "-b", "main"]);
        f.git(&["config", "user.name", "Test"]);
        f.git(&["config", "user.email", "test@example.invalid"]);
        fs::write(f.repo.join("base"), "initial").unwrap();
        f.git(&["add", "base"]);
        f.git(&["commit", "-m", "initial"]);
        f.git(&["branch", BRANCH]);
        f.git(&[
            "remote",
            "add",
            "origin",
            "https://github.com/owner/repo.git",
        ]);
        let bin = f.dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        script(
            &bin.join("gh"),
            r"#!/usr/bin/env python3
import json, pathlib, sys, socket
root = pathlib.Path(__file__).resolve().parent.parent
assert sys.argv[1:] == ['api','graphql','--hostname','github.com','--input','-']
r = json.load(sys.stdin)
assert r['query'].startswith('query ') and 'mutation' not in r['query']
assert r['variables'] == {'owner':'owner','name':'repo','number':42}
with (root / 'reads').open('a') as log: log.write('read\n')
if (root / 'fail').exists(): sys.exit(1)
if (root / 'pause').exists() and (root / 'reads').read_text().count('read') == 2:
    with socket.create_connection(('127.0.0.1',int((root/'pause').read_text())),timeout=10) as s: s.recv(1)
print((root / 'response').read_text())
",
        );
        script(&bin.join("omp"), "#!/bin/sh\npwd > \"$HOME/launched\"\n");
        f.ok(&["install", "--minimal"]);
        fs::write(f.dir.path().join("tracker/config.toml"),format!("schema = 2\nuse = 'std.compositions.{composition}'\n[imports]\nstd = 'builtin:standard@1'\n[skill]\npath = ''\n[run]\nbase = 'main'\n")).unwrap();
        f.id = f.create();
        f.pr = json!({"id":"PR_42","number":42,"url":URL,"state":"OPEN","baseRefName":"main","headRefName":BRANCH,
            "headRefOid":f.git(&["rev-parse",BRANCH]),"headRef":{"name":BRANCH},"headRepository":{"nameWithOwner":"owner/repo"},"repository":{"nameWithOwner":"owner/repo"}});
        f.snapshot(&f.pr);
        f
    }
    fn create(&self) -> String {
        self.ok(&[
            "create",
            "Adopt fixture",
            "--repo",
            self.repo.to_str().unwrap(),
            "--field",
            "scope=continue work",
            "--field",
            "acceptance_criteria=verify work",
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned()
    }
    fn snapshot(&self, pr: &Value) {
        fs::write(
            self.dir.path().join("response"),
            json!({"data":{"repository":{"nameWithOwner":"owner/repo","pullRequest":pr}}})
                .to_string(),
        )
        .unwrap();
    }
    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        let root = self.dir.path();
        self.dir
            .bind(&mut c)
            .arg("--json")
            .args(args)
            .current_dir(root)
            .env("TRK_HOME", root.join("tracker"))
            .env("HOME", root)
            .env("TRK_ACTOR", HUMAN)
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_DIR")
            .env_remove("TRK_NOW")
            .env("GIT_CEILING_DIRECTORIES", root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .env(
                "PATH",
                std::env::join_paths(
                    std::iter::once(root.join("bin"))
                        .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
                )
                .unwrap(),
            );
        c
    }
    fn git(&self, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(&self.repo)
            .env("HOME", self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_ALLOW_PROTOCOL", "file")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().to_owned()
    }
    fn ok(&self, args: &[&str]) -> Value {
        response(&mut self.command(args), true)
    }
    fn refuse(&self, args: &[&str]) -> Value {
        response(&mut self.command(args), false)
    }
    fn session(&self, run: &Value, args: &[&str], ok: bool) -> Value {
        response(
            self.command(args)
                .env("TRK_ACTOR", run["identity"]["actor"].as_str().unwrap())
                .env("TRK_RUN_ID", run["run_id"].as_str().unwrap()),
            ok,
        )
    }
    fn adopt(&self) -> [&str; 4] {
        ["adopt", &self.id, "--pr", URL]
    }
    fn branch<'a>(&'a self, name: &'a str) -> [&'a str; 6] {
        ["adopt", &self.id, "--branch", name, "--base", "main"]
    }
    fn show(&self) -> Value {
        self.ok(&["show", &self.id, "--with", "claims,runs,notes", "--verbose"])
    }
}

#[test]
fn preview_adopt_launch_and_observe_exact_pr_without_rewriting_the_old_run() {
    let f = Fixture::new("github");
    f.ok(&["note", &f.id, "Historical verification only"]);
    let old = f.ok(&["run", &f.id, "--print", "--full"]);
    let old_path = Path::new(old["workspace"]["worktree"].as_str().unwrap());
    f.session(&old, &["release", &f.id], true);
    fs::write(old_path.join("base"), "staged").unwrap();
    f.git(&["-C", old_path.to_str().unwrap(), "add", "base"]);
    fs::write(old_path.join("base"), "unstaged").unwrap();
    let history = f.show();
    let refs = f.git(&["show-ref"]);
    let db = f.dir.path().join("tracker/trk.db");
    let bytes = fs::read(&db).unwrap();
    let preview = response(
        f.command(&f.adopt())
            .arg("--dry-run")
            .env("TRK_ACTOR", "agent:omp:preview"),
        true,
    );
    assert_eq!(preview["current_workspace"]["clean"], false);
    assert_eq!(
        preview["current_workspace"]["branch"],
        format!("trk/{}", f.id)
    );
    assert_eq!(preview["binding"]["branch"], BRANCH);
    assert_eq!(preview["binding"]["observed_head"], f.pr["headRefOid"]);
    assert_eq!(preview["fresh_verification_required"], true);
    let target = Path::new(preview["binding"]["worktree"].as_str().unwrap());
    assert!(!target.exists());
    assert_eq!(fs::read(db).unwrap(), bytes);
    assert_eq!(f.show(), history);
    let adopted = f.ok(&f.adopt());
    let binding = &adopted["binding"];
    assert_eq!(binding["actor"], HUMAN);
    assert_eq!(binding["revision"], 1);
    assert_eq!(binding["pr"]["id"], "PR_42");
    assert_eq!(f.git(&["show-ref"]), refs);
    assert_eq!(
        f.git(&["-C", old_path.to_str().unwrap(), "show", ":base"]),
        "staged"
    );
    assert_eq!(
        fs::read_to_string(old_path.join("base")).unwrap(),
        "unstaged"
    );
    assert_eq!(
        f.git(&["-C", target.to_str().unwrap(), "branch", "--show-current"]),
        BRANCH
    );
    let shown = f.show();
    for key in [
        "claims", "runs", "notes", "launches", "state", "claim", "waiting",
    ] {
        assert_eq!(shown[key], history[key], "{key}");
    }
    assert_eq!(shown["work_binding"], *binding);
    assert_eq!(f.ok(&f.adopt())["action"], "unchanged");
    assert_eq!(f.show(), shown);
    let preview = f.ok(&["run", &f.id, "--dry-run"]);
    assert_eq!(preview["worktree"], binding["worktree"]);
    assert_eq!(preview["work_binding"], *binding);
    assert_eq!(preview["base"], "main");
    let run = f.ok(&["run", &f.id, "--print", "--full"]);
    assert_eq!(run["work_binding"], *binding);
    assert_eq!(run["identity"]["branch"], BRANCH);
    let wait = ["wait", &f.id, "--gate", "pr-merged", "--reason", "observe"];
    for dry in [true, false] {
        let mut args = wait.to_vec();
        args.extend(["--param", "pr=43"]);
        if dry {
            args.push("--dry-run");
        }
        let error = f.session(&run, &args, false);
        assert!(
            error.to_string().contains("PR_IDENTITY_MISMATCH"),
            "{error}"
        );
        assert_eq!(f.show()["claim"]["run_id"], run["run_id"]);
    }
    let mut changed = f.pr.clone();
    changed["id"] = json!("PR_other");
    f.snapshot(&changed);
    f.session(&run, &wait, false);
    assert_eq!(f.show()["state"], "claimed");
    f.snapshot(&f.pr);
    let accepted = f.session(&run, &wait, true);
    assert_eq!(accepted["state"], "waiting");
    assert_eq!(accepted["waiting"]["inputs"]["pr"], 42);
    assert_eq!(accepted["waiting"]["context"]["head"], BRANCH);
    assert_eq!(
        accepted["waiting"]["obligations"]["selected_plan"]["work_binding"],
        *binding
    );
    assert!(accepted["waiting"]["result"].is_null());
    assert!(
        f.refuse(&f.adopt())["message"]
            .as_str()
            .unwrap()
            .contains("wait")
    );
}

#[test]
fn branch_uses_selected_checkout_and_preserves_revisions() {
    let f = Fixture::new("local");
    let args = f.branch(BRANCH);
    let preview = response(f.command(&args).arg("--dry-run"), true);
    assert_eq!(preview["binding"]["branch"], BRANCH);
    assert!(preview["binding"]["pr"].is_null());
    assert_eq!(f.refuse(&f.adopt())["reason"], "INCOMPATIBLE_POLICY");
    let binding = f.ok(&args)["binding"].clone();
    let path = Path::new(binding["worktree"].as_str().unwrap());
    let launched = f.ok(&["run", &f.id, "--foreground"]);
    assert_eq!(launched["exit_code"], 0);
    assert_eq!(
        fs::read_to_string(f.dir.path().join("launched"))
            .unwrap()
            .trim(),
        path.to_str().unwrap()
    );
    let historical = f.show()["launches"].clone();
    f.git(&["branch", "other"]);
    let second = f.ok(&f.branch("other"));
    assert_eq!(second["binding"]["previous_revision"], 1);
    assert_eq!(second["binding"]["revision"], 2);
    assert_eq!(f.show()["launches"], historical);
    assert!(path.join(".git").is_file());
    let other = f.create();
    let error = f.refuse(&["adopt", &other, "--branch", BRANCH, "--base", "main"]);
    assert_eq!(error["owner"], f.id);
    let resumed = f.ok(&args);
    assert_eq!(resumed["binding"]["worktree"], binding["worktree"]);
    assert_eq!(resumed["binding"]["revision"], 3);
    fs::write(path.join("base"), "uncommitted").unwrap();
    f.refuse(&args);
    f.refuse(&["run", &f.id, "--dry-run"]);
    assert_eq!(
        fs::read_to_string(path.join("base")).unwrap(),
        "uncommitted"
    );
    assert!(!f.dir.path().join("reads").exists());
}

#[test]
fn refusal_never_changes_owner_or_borrows_a_checkout() {
    let f = Fixture::new("github");
    let args = f.adopt();
    let reject = response(
        f.command(&args).env("TRK_ACTOR", "agent:omp:fixture"),
        false,
    );
    assert_eq!(reject["code"], "not_permitted");
    f.refuse(&[
        "adopt",
        &f.id,
        "--pr",
        "https://github.com/owner/other/pull/42",
    ]);
    for conflict in ["--base", "--branch"] {
        assert!(
            !f.command(&args)
                .args([conflict, "main"])
                .output()
                .unwrap()
                .status
                .success()
        );
    }
    f.refuse(&f.branch("missing"));
    f.refuse(&["adopt", &f.id, "--branch", BRANCH, "--base", "other"]);
    f.ok(&["claim", &f.id]);
    f.refuse(&args);
    assert_eq!(f.show()["claim"]["actor"], HUMAN);
    f.ok(&["release", &f.id]);
    let uncertain = f.ok(&["run", &f.id, "--print", "--full"]);
    assert!(
        f.refuse(&args)["message"]
            .as_str()
            .unwrap()
            .contains("launch")
    );
    f.session(&uncertain, &["release", &f.id], true);
    assert!(!f.dir.path().join("reads").exists());
    let other = f.dir.path().join("borrowed");
    f.git(&["worktree", "add", other.to_str().unwrap(), BRANCH]);
    fs::write(other.join("base"), "keep").unwrap();
    let err = f.refuse(&args);
    assert_eq!(err["registered_path"], json!(other), "{err}");
    assert_eq!(fs::read_to_string(other.join("base")).unwrap(), "keep");
    assert!(f.show().get("work_binding").is_none());
}

#[test]
fn fails_closed_on_provider_errors_and_identity_or_head_drift() {
    let f = Fixture::new("github");
    let before = f.git(&["worktree", "list", "--porcelain"]);
    for (key, value) in [
        ("state", json!("CLOSED")),
        ("state", json!("MERGED")),
        ("baseRefName", json!("release")),
        ("headRef", Value::Null),
        ("headRepository", json!({"nameWithOwner":"other/repo"})),
        ("headRefOid", json!("a".repeat(40))),
        ("number", json!(3)),
    ] {
        let mut pr = f.pr.clone();
        pr[key] = value;
        f.snapshot(&pr);
        response(f.command(&f.adopt()).arg("--dry-run"), false);
        f.refuse(&f.adopt());
    }
    fs::write(f.dir.path().join("fail"), "").unwrap();
    f.refuse(&f.adopt());
    assert_eq!(f.git(&["worktree", "list", "--porcelain"]), before);
    assert!(f.show().get("work_binding").is_none());
}

#[test]
fn remote_only_pr_requires_an_advertised_branch_and_never_pushes() {
    let f = Fixture::new("github");
    let remote = f.dir.path().join("upstream.git");
    f.git(&["clone", "--bare", ".", remote.to_str().unwrap()]);
    f.git(&["branch", "-d", BRANCH]);
    // Transport is file-only. Keep the trusted GitHub URL visible to policy inspection.
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|dir| dir.join("git"))
        .find(|path| path.is_file())
        .unwrap();
    script(
        &f.dir.path().join("bin/git"),
        &format!(
            r"#!/usr/bin/env python3
import os,sys
args=sys.argv[1:]
if 'ls-remote' in args or 'fetch' in args:
    args[args.index('origin')] = {remote:?}
assert 'push' not in args
os.execv({real:?}, ['git',*args])
"
        ),
    );
    let refs = f.git(&["--git-dir", remote.to_str().unwrap(), "show-ref"]);
    let preview = response(f.command(&f.adopt()).arg("--dry-run"), true);
    assert_eq!(preview["action"], "fetch");
    assert_eq!(f.git(&["branch", "--list", BRANCH]), "");
    let adopted = f.ok(&f.adopt());
    assert_eq!(
        adopted["binding"]["observed_head"],
        f.git(&["rev-parse", BRANCH])
    );
    assert_eq!(
        f.git(&["--git-dir", remote.to_str().unwrap(), "show-ref"]),
        refs
    );
    let mut deleted = f.pr.clone();
    deleted["headRef"] = Value::Null;
    f.snapshot(&deleted);
    f.refuse(&["run", &f.id, "--dry-run"]);
    assert_eq!(f.show()["state"], "open");
}

#[test]
fn interrupted_publication_preserves_prior_binding_and_recovers_only_the_journaled_checkout() {
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::time::Duration;
    let f = Fixture::new("github");
    f.git(&["branch", "earlier"]);
    let old = f.ok(&f.branch("earlier"))["binding"].clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let pause = f.dir.path().join("pause");
    fs::write(&pause, listener.local_addr().unwrap().port().to_string()).unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || tx.send(listener.accept().unwrap().0).unwrap());
    let mut child = f.command(&f.adopt()).spawn().unwrap();
    let socket = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(f.refuse(&f.branch("earlier"))["code"], "busy");
    assert_eq!(f.show()["work_binding"], old);
    child.kill().unwrap();
    child.wait().unwrap();
    drop(socket);
    fs::remove_file(pause).unwrap();
    let checkouts = f.git(&["worktree", "list", "--porcelain"]);
    assert!(checkouts.contains("branch refs/heads/feature/existing"));
    let preview = response(f.command(&f.adopt()).arg("--dry-run"), true);
    assert_eq!(preview["recovery"], true);
    assert_eq!(preview["action"], "reuse");
    assert_eq!(f.show()["work_binding"], old);
    let adopted = f.ok(&f.adopt());
    assert_eq!(adopted["binding"]["revision"], 2);
    assert_eq!(f.git(&["worktree", "list", "--porcelain"]), checkouts);
}
