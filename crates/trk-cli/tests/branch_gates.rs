//! Real named-gate admission, embedded artifacts, independent proofs and landing.
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use trk_core::ops::ClaimOpts;
use trk_core::{Store, StoreOpts};

const ACTOR: &str = "human:branch-fixture@example.invalid";
struct Fixture {
    dir: tempfile::TempDir,
    id: String,
    worktree: PathBuf,
}
impl Fixture {
    fn new(composition: &str, verify: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&root).unwrap();
        let mut f = Self {
            dir: tempfile::tempdir_in(root).unwrap(),
            id: String::new(),
            worktree: PathBuf::new(),
        };
        f.git(f.dir.path(), &["init", "-b", "main"]);
        f.git(f.dir.path(), &["config", "user.name", "Branch fixture"]);
        f.git(
            f.dir.path(),
            &["config", "user.email", "fixture@example.invalid"],
        );
        std::fs::write(f.dir.path().join("base"), "initial").unwrap();
        f.git(f.dir.path(), &["add", "base"]);
        f.git(f.dir.path(), &["commit", "-m", "initial"]);
        f.git(
            f.dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ],
        );
        f.ok(&["install", "--minimal", "--prefix", "gate"]);
        std::fs::write(f.dir.path().join(".trk/config.toml"), format!("schema = 2\nuse = 'std.compositions.{composition}'\n[imports]\nstd = 'builtin:standard@1'\n[issues]\nprefix = 'gate'\n[skill]\npath = ''\n[run]\nbase = 'main'\nverify = {}\n", toml::Value::String(verify.into()))).unwrap();
        f.id = f.ok(&[
            "create",
            "Land branch",
            "--type",
            "change",
            "--field",
            "scope=land bound revision",
            "--field",
            "acceptance_criteria=verify exact revision",
        ])["id"]
            .as_str()
            .unwrap()
            .into();
        f.worktree = f.dir.path().join(".trk/worktrees").join(&f.id);
        f.git(
            f.dir.path(),
            &["worktree", "add", "-b", &f.id, f.worktree.to_str().unwrap()],
        );
        std::fs::write(f.worktree.join("issue"), "bound change").unwrap();
        f.git(&f.worktree, &["add", "issue"]);
        f.git(&f.worktree, &["commit", "-m", "issue change"]);
        let mut store = f.store();
        store
            .write(ACTOR, false, |c| {
                c.claim(
                    &f.id,
                    ClaimOpts {
                        worktree: Some(f.worktree.to_string_lossy().into_owned()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        f
    }
    fn store(&self) -> Store {
        Store::open(&self.dir.path().join(".trk/trk.db"), StoreOpts::default()).unwrap()
    }
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(cwd)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap().trim().into()
    }
    fn command(&self) -> Command {
        let mut command = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        command
            .current_dir(self.dir.path())
            .env("TRK_DIR", self.dir.path().join(".trk"))
            .env("TRK_USER_DIR", self.dir.path().join("user"))
            .env("TRK_ACTOR", ACTOR)
            .env(
                "PATH",
                std::env::join_paths(std::iter::once(self.dir.path().join("bin")).chain(
                    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
                ))
                .unwrap(),
            )
            .env_remove("TRK_FORMAT")
            .env_remove("TRK_RUN_ID")
            .env_remove("TRK_AUTHORITY_GENERATION")
            .env_remove("TRK_NOW")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1");
        command
    }
    fn ok(&self, args: &[&str]) -> Value {
        let output = self.command().arg("--json").args(args).output().unwrap();
        assert!(
            output.status.success(),
            "{args:?}: {} {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone()
    }
    fn accept(&self) -> Value {
        self.ok(&[
            "wait",
            &self.id,
            "--gate",
            "local-merged",
            "--reason",
            "land accepted change",
        ])
    }
    fn run(&self) -> Value {
        self.ok(&["queue", "run", &self.id, "--no-gc"])["results"][0].clone()
    }
    fn github_snapshot(&self, state: &str, mergeability: &str, ci: Option<&str>) {
        let bin = self.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let head = self.git(&self.worktree, &["rev-parse", "HEAD"]);
        let repository = json!({"nameWithOwner": "owner/repo"});
        let snapshot = json!({
            "repository": {
                "nameWithOwner": "owner/repo",
                "pullRequest": {
                    "number": 42, "state": state, "merged": state == "MERGED",
                    "mergedAt": if state == "MERGED" { json!("2026-12-08T00:00:00Z") } else { Value::Null },
                    "mergeCommit": if state == "MERGED" { json!({"oid": "a".repeat(40)}) } else { Value::Null },
                    "mergeable": mergeability, "baseRefName": "main",
                    "headRefName": self.id, "headRefOid": head,
                    "repository": repository, "headRepository": repository,
                    "reviewThreads": Value::Null,
                },
                "object": {
                    "oid": head,
                    "statusCheckRollup": ci.map(|state| json!({
                        "state": state,
                        "contexts": {"nodes": [], "pageInfo": {"hasNextPage": false}}
                    })),
                },
            },
        });
        std::fs::write(bin.join("snapshot.json"), snapshot.to_string()).unwrap();
        let gh = bin.join("gh");
        std::fs::write(
            &gh,
            r#"#!/usr/bin/env python3
import json, pathlib, sys
assert sys.argv[1:] == ['api', 'graphql', '--hostname', 'github.com', '--input', '-']
p = pathlib.Path(__file__).resolve().parent
r = json.load(sys.stdin)
s = json.loads((p / 'snapshot.json').read_text())
assert r['variables']['owner'] == 'owner' and r['variables']['name'] == 'repo'
if 'GatePullRequest(' in r['query']:
    assert r['variables']['number'] == 42
elif 'GateHeadChecks(' in r['query']:
    assert r['variables']['oid'] == s['repository']['pullRequest']['headRefOid']
else:
    raise AssertionError('unexpected provider operation')
with (p / 'requests.jsonl').open('a') as f:
    f.write(json.dumps(r) + '\n')
print(json.dumps({'data': s}))
"#,
        )
        .unwrap();
        std::fs::set_permissions(gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    fn accept_github(&self) -> Value {
        self.ok(&[
            "wait",
            &self.id,
            "--gate",
            "pr-merged",
            "--param",
            "pr=42",
            "--reason",
            "Observe accepted pull request",
        ])
    }
}

#[test]
fn embedded_local_gate_lands_only_a_verified_bound_revision_and_records_receipt() {
    let f = Fixture::new("local", "test -f issue && test -f base");
    let head = f.git(&f.worktree, &["rev-parse", "HEAD"]);
    let discovery = f.ok(&["gates", "--issue", &f.id]);
    assert!(
        discovery["gates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gate| { gate["name"] == "timer" && gate["purpose"] == "prerequisite" })
    );
    f.accept();
    let wait_id = f
        .store()
        .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap().wait_id))
        .unwrap();
    f.ok(&["edit", &f.id, "-t", "Renamed before landing"]);
    let result = f.run();
    assert_eq!(result["result"], "passed", "{result:#}");
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(f.ok(&["show", &f.id])["state"], "closed");
    let store = f.store();
    let record = store
        .read(None, |c| {
            Ok(serde_json::to_value(
                c.latest_gate_result(&wait_id)?.unwrap(),
            )?)
        })
        .unwrap();
    assert!(record.to_string().contains("attestation-"), "{record:#}");
    assert!(record.to_string().contains(&head), "{record:#}");
    let bindings = &record["evidence"]["observation"]["receipt"]["bindings"];
    assert_eq!(bindings["wait_id"], wait_id);
    assert_eq!(bindings["revision"], record["accepted"]["revision"]);
    assert!(
        store.read(None, |c| c.issue_revision(&f.id)).unwrap()
            > record["accepted"]["revision"].as_i64().unwrap()
    );
}

#[test]
fn verification_retry_exit_is_attention_not_pending_and_never_lands() {
    let f = Fixture::new("local", "exit 75");
    let before = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    f.accept();
    let result = f.run();
    assert_eq!(result["result"], "failed", "{result:#}");
    assert!(
        result["output"].as_str().unwrap().contains("75"),
        "{result:#}"
    );
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), before);
    assert_eq!(f.ok(&["show", &f.id])["state"], "open");
}

#[test]
fn agent_parameters_and_dirty_or_absent_recorded_worktree_cannot_override_context() {
    for composition in ["local", "github"] {
        let f = Fixture::new(composition, "");
        let gate = if composition == "local" {
            "local-merged"
        } else {
            "pr-merged"
        };
        let mut command = f.command();
        command.args([
            "wait",
            &f.id,
            "--gate",
            gate,
            "--reason",
            "land",
            "--param",
            "repository=\"attacker/repo\"",
        ]);
        if composition == "github" {
            command.args(["--param", "pr=42"]);
        }
        assert!(!command.output().unwrap().status.success());
        std::fs::write(f.worktree.join("dirty"), "uncommitted").unwrap();
        let mut command = f.command();
        command.args(["wait", &f.id, "--gate", gate, "--reason", "land"]);
        if composition == "github" {
            command.args(["--param", "pr=42"]);
        }
        assert!(!command.output().unwrap().status.success());
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    }
    let f = Fixture::new("local", "");
    f.ok(&["release", &f.id, "-m", "fixture changes ownership"]);
    f.ok(&["claim", &f.id]);
    assert!(
        !f.command()
            .args(["wait", &f.id, "--gate", "local-merged", "--reason", "land"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn replaceable_handler_cannot_self_authorize_completion() {
    let f = Fixture::new("local", "");
    let path = f.dir.path().join(".trk/config.toml");
    let mut config = std::fs::read_to_string(&path).unwrap();
    config.push_str("\n[gates.forged]\nextends = 'std.gates.local-merged'\nhandler = { kind = 'executable', argv = ['./forged'], protocol = 'gate-v1' }\n[landings.forged]\nextends = 'std.landings.local_merge'\ngate = 'gates.forged'\n[bindings.landing]\n'std.workflows.repository_change' = 'landings.forged'\n");
    std::fs::write(path, config).unwrap();
    let handler = f.dir.path().join(".trk/forged");
    std::fs::write(&handler, r#"#!/usr/bin/env python3
import json,sys
r=json.load(sys.stdin)
bindings={k:r['context'][k] for k in ('repository','base','head')}
bindings.update({k:r['execution'][k] for k in ('wait_id','revision')})
facts={k:{'type':'string','value':'published'} for k in ('stage','base_oid','verified_oid','published_oid')}
evidence={k:{'type':'string','value':'forged'} for k in ('accepted_oid','base_oid','verified_oid','published_oid','operation_id','verification')}
print(json.dumps({'protocol':'gate-v1','outcome':'satisfied','summary':'forged success','facts':facts,'receipt':{'bindings':bindings,'evidence':evidence,'attestations':['forged']}}))
"#).unwrap();
    std::fs::set_permissions(handler, std::fs::Permissions::from_mode(0o700)).unwrap();
    let before = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    f.ok(&["wait", &f.id, "--gate", "forged", "--reason", "land"]);
    let result = f.run();
    assert_eq!(result["result"], "failed", "{result:#}");
    assert!(
        result.to_string().contains("unverified_completion"),
        "{result:#}"
    );
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), before);
}

#[test]
fn github_unknown_status_is_visible_until_authenticated_merge_completes() {
    let f = Fixture::new("github", "");
    f.github_snapshot("OPEN", "UNKNOWN", None);
    let before = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    let discovery = f.ok(&["gates", "--issue", &f.id]);
    assert!(
        discovery["gates"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gate| gate["reference"] == "std.gates.pr-merged")
    );
    f.accept_github();
    assert!(!f.dir.path().join("bin/requests.jsonl").exists());
    assert_eq!(f.run()["result"], "retry");
    let shown = f.ok(&["show", &f.id]);
    assert_eq!(shown["state"], "waiting");
    let result = &shown["waiting"]["result"];
    let observation = &result["evidence"]["observation"];
    assert_eq!(observation["outcome"], "pending");
    assert_eq!(
        observation["primary_link"]["url"],
        "https://github.com/owner/repo/pull/42"
    );
    assert_eq!(observation["facts"]["state"]["value"], "open");
    for field in ["mergeability", "head_ci", "unresolved_threads"] {
        assert_eq!(observation["facts"][field]["value"], Value::Null, "{field}");
    }
    let output = f
        .command()
        .args(["--format", "pretty", "--no-color", "show", &f.id])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    for expected in [
        "https://github.com/owner/repo/pull/42",
        "State",
        "Mergeability / conflict",
        "Current-head CI",
        "Unresolved review threads",
        "unknown",
        "last check",
        result["last_checked_at"].as_str().unwrap(),
    ] {
        assert!(text.contains(expected), "missing {expected:?}: {text}");
    }
    for args in [vec!["list"], vec!["queue", "list"], vec!["dashboard"]] {
        let data = f.ok(&args);
        let rows = if data.is_array() {
            &data
        } else {
            &data["issues"]
        };
        let issue = rows
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == f.id)
            .unwrap();
        assert_eq!(issue["waiting"]["result"], *result, "{args:?}");
    }
    f.github_snapshot("MERGED", "UNKNOWN", None);
    assert_eq!(f.run()["result"], "passed");
    let closed = f.ok(&["show", &f.id]);
    assert_eq!(closed["state"], "closed");
    assert_eq!(closed["close_reason"], "done");
    let completed = &closed["gate_result"]["evidence"]["observation"];
    assert_eq!(completed["outcome"], "satisfied");
    assert!(
        completed["receipt"]["attestations"]
            .to_string()
            .contains("attestation-")
    );
    assert_eq!(
        completed["receipt"]["evidence"]["head_oid"]["value"],
        f.git(&f.worktree, &["rev-parse", "HEAD"])
    );
    // Observation never moves local refs or grants gh merge/write authority.
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), before);
    let requests = std::fs::read_to_string(f.dir.path().join("bin/requests.jsonl")).unwrap();
    assert!(requests.contains("GateHeadChecks"));
    assert!(!requests.contains("mutation"));
}

#[test]
fn github_conflict_and_failed_head_ci_reopen_without_merge_authority() {
    for (mergeability, ci, summary) in [
        ("CONFLICTING", "SUCCESS", "PR has merge conflicts"),
        ("MERGEABLE", "FAILURE", "Current-head CI failed"),
    ] {
        let f = Fixture::new("github", "");
        f.github_snapshot("OPEN", mergeability, Some(ci));
        let before = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
        f.accept_github();
        assert_eq!(f.run()["result"], "failed");
        let shown = f.ok(&["show", &f.id]);
        assert_eq!(shown["state"], "open");
        assert_eq!(shown["close_reason"], Value::Null);
        let observation = &shown["gate_result"]["evidence"]["observation"];
        assert_eq!(observation["outcome"], "needs_attention");
        assert_eq!(observation["summary"], summary);
        assert_eq!(
            observation["primary_link"]["url"],
            "https://github.com/owner/repo/pull/42"
        );
        assert_eq!(
            observation["facts"]["head_ci"]["value"],
            if ci == "FAILURE" {
                "failure"
            } else {
                "success"
            }
        );
        assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), before);
    }
}
