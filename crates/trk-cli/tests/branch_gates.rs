//! Real named-gate admission, embedded artifacts, independent proofs and landing.
#![allow(
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use serde_json::{Value, json};
use std::fmt::Write as _;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use trk_core::ops::ClaimOpts;
use trk_core::{Store, StoreOpts};

mod support;

const ACTOR: &str = "human:branch-fixture@example.invalid";
struct Fixture {
    dir: support::FixtureDir,
    home: tempfile::TempDir,
    id: String,
    worktree: PathBuf,
}
impl Fixture {
    fn new(composition: &str, verify: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&root).unwrap();
        let mut f = Self {
            dir: support::FixtureDir::new(tempfile::tempdir_in(&root).unwrap()),
            home: tempfile::tempdir_in(&root).unwrap(),
            id: String::new(),
            worktree: PathBuf::new(),
        };
        f.init_repo(f.dir.path());
        f.git(
            f.dir.path(),
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/owner/repo.git",
            ],
        );
        f.ok(&["install", "--minimal"]);
        std::fs::write(f.dir.path().join(".trk/config.toml"), format!("schema = 2\nuse = 'std.compositions.{composition}'\n[imports]\nstd = 'builtin:standard@1'\n[skill]\npath = ''\n[run]\nbase = 'main'\nverify = {}\n", toml::Value::String(verify.into()))).unwrap();
        (f.id, f.worktree) = f.claim_branch(f.dir.path(), "issue");
        f
    }
    fn init_repo(&self, repo: &Path) {
        std::fs::create_dir_all(repo).unwrap();
        self.git(repo, &["init", "-b", "main"]);
        self.git(repo, &["config", "user.name", "Branch fixture"]);
        self.git(repo, &["config", "user.email", "fixture@example.invalid"]);
        std::fs::write(repo.join("base"), "initial").unwrap();
        self.git(repo, &["add", "base"]);
        self.git(repo, &["commit", "-m", "initial"]);
    }
    fn claim_branch(&self, repo: &Path, file: &str) -> (String, PathBuf) {
        let id = self.ok(&[
            "create",
            "--repo",
            repo.to_str().unwrap(),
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
            .to_owned();
        let worktree = self.dir.path().join(".trk/worktrees").join(&id);
        self.git(
            repo,
            &[
                "worktree",
                "add",
                "-b",
                &format!("trk/{id}"),
                worktree.to_str().unwrap(),
            ],
        );
        std::fs::write(worktree.join(file), "bound change").unwrap();
        self.git(&worktree, &["add", file]);
        self.git(&worktree, &["commit", "-m", "issue change"]);
        let mut store = self.store();
        store
            .write(ACTOR, false, |c| {
                c.claim(
                    &id,
                    ClaimOpts {
                        worktree: Some(worktree.to_string_lossy().into_owned()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        (id, worktree)
    }
    fn store(&self) -> Store {
        Store::open(&self.dir.path().join(".trk/trk.db"), StoreOpts::default()).unwrap()
    }
    fn git(&self, cwd: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .env("HOME", self.home.path())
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
        self.dir
            .bind(&mut command)
            .current_dir(self.dir.path())
            .env_remove("TRK_DIR")
            .env("HOME", self.home.path())
            .env("TRK_HOME", self.dir.path().join(".trk"))
            .env("TRK_USER_DIR", self.dir.path().join("user"))
            .env("TRK_ACTOR", ACTOR)
            .env("GH_HOST", "untrusted.example")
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
        self.accept_for(&self.id)
    }
    fn accept_for(&self, id: &str) -> Value {
        self.ok(&[
            "wait",
            id,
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
        self.github_snapshot_on("github.com", "owner/repo", state, mergeability, ci);
    }
    fn github_snapshot_on(
        &self,
        host: &str,
        head_repository: &str,
        state: &str,
        mergeability: &str,
        ci: Option<&str>,
    ) {
        let bin = self.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let head = self.git(&self.worktree, &["rev-parse", "HEAD"]);
        let repository = json!({"nameWithOwner": "owner/repo"});
        let snapshot = json!({
            "repository": {
                "nameWithOwner": "owner/repo",
                "pullRequest": {
                    "id": "PR_42", "url": format!("https://{host}/owner/repo/pull/42"),
                    "number": 42, "state": state, "merged": state == "MERGED",
                    "headRef": {"name": format!("trk/{}", self.id)},
                    "mergedAt": if state == "MERGED" { json!("2026-12-08T00:00:00Z") } else { Value::Null },
                    "mergeCommit": if state == "MERGED" { json!({"oid": "a".repeat(40)}) } else { Value::Null },
                    "mergeable": mergeability, "baseRefName": "main",
                    "headRefName": format!("trk/{}", self.id), "headRefOid": head,
                    "repository": repository, "headRepository": {"nameWithOwner": head_repository},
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
        std::fs::write(bin.join("hostname"), host).unwrap();
        let gh = bin.join("gh");
        std::fs::write(
            &gh,
            r"#!/usr/bin/env python3
import json, pathlib, sys
assert sys.argv[1:] == ['api', 'graphql', '--hostname', (pathlib.Path(__file__).resolve().parent / 'hostname').read_text(), '--input', '-']
p = pathlib.Path(__file__).resolve().parent
r = json.load(sys.stdin)
number = r['variables'].get('number')
admission = 'TrkPullRequest(' in r['query']
if not admission and (number in (43, 44) or (p / 'hold').exists()):
    import time
    with (p / 'slow-read').open('a') as f:
        f.write('entered\n')
    deadline = time.monotonic() + 25
    while not (p / 'release').exists():
        if time.monotonic() >= deadline: sys.exit('provider barrier timed out')
        time.sleep(0.02)
s = json.loads((p / (f'{number}.json' if number in (43, 44) else 'snapshot.json')).read_text())
expected = s['repository']['pullRequest']['headRepository']['nameWithOwner'] if 'GateHeadChecks(' in r['query'] else 'owner/repo'
assert r['variables']['owner'] + '/' + r['variables']['name'] == expected
if admission:
    assert r['query'].startswith('query ') and 'mutation' not in r['query']
    assert number in (42, 43, 44)
elif 'GatePullRequest(' in r['query']:
    assert number == s['repository']['pullRequest']['number']
elif 'GateHeadChecks(' in r['query']:
    assert r['variables']['oid'] == s['repository']['pullRequest']['headRefOid']
    s['repository']['nameWithOwner'] = expected
else:
    raise AssertionError('unexpected provider operation')
with (p / ('admissions.jsonl' if admission else 'requests.jsonl')).open('a') as f:
    f.write(json.dumps(r) + '\n')
if (p / 'denied').exists():
    sys.exit('authorization failed')
print(json.dumps({'data': s}))
",
        )
        .unwrap();
        std::fs::set_permissions(gh, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    // File origins include the canonical fixture path. Resolve the launch
    // directly against 3.3.0, independently of the CLI's compatibility overlay.
    fn record_330_launch(&self, gate: &str) -> String {
        use trk_core::config_v2::catalog::Catalog;
        use trk_core::config_v2::gate_discovery::{GateWorkspace, discover};
        use trk_core::config_v2::graph::ImportGraph;
        use trk_core::config_v2::resources::Standard330Resources;

        let config = self.dir.path().join(".trk/config.toml");
        let graph = ImportGraph::load(&config, &Standard330Resources).unwrap();
        let catalog = Catalog::resolve(None, &graph).unwrap();
        let (active, _) = catalog.select_type(Some("change")).unwrap();
        let workflow = &active.route.value.workflow;
        let landing = &catalog.bindings[&workflow.identity].value.landing;
        let kind = &catalog.resources.landings[&landing.identity].kind;
        let workspace = GateWorkspace {
            issue_worktree: true,
            branch: Some(format!("trk/{}", self.id)),
            base: Some("main".into()),
            repository: Some(self.dir.path().join(".git").to_string_lossy().into_owned()),
        };
        let gates = discover(&catalog, &self.id, workflow, Some(landing), &workspace).unwrap();
        let plan = json!({
            "workflow": {"reference": workflow},
            "landing": {"reference": landing},
            "workspace": {"kind": "issue_worktree", "deliverable": "branch"},
            "landing_kind": kind.as_ref().unwrap().value,
            "gates": gates,
        });
        self.store()
            .write(ACTOR, false, |c| {
                let claim = c.active_claim(&self.id)?.unwrap();
                c.event(
                    Some(&self.id),
                    "set",
                    json!({"claim": claim.id, "launch_plan": plan}),
                )?;
                Ok(())
            })
            .unwrap();
        gates.select(gate).unwrap().definition_fingerprint.clone()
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
    fn configure_github_host(&self, host: &str) {
        let path = self.dir.path().join(".trk/config.toml");
        let mut config = std::fs::read_to_string(&path).unwrap();
        write!(
            config,
            r"
[gates.enterprise]
extends = 'std.gates.pr-merged'
display = {{ link_hosts = ['{host}'], fields = [
  {{ key = 'state', label = 'State', type = 'string' }},
  {{ key = 'mergeability', label = 'Mergeability', type = 'string' }},
  {{ key = 'head_ci', label = 'CI', type = 'string' }},
  {{ key = 'unresolved_threads', label = 'Threads', type = 'integer' }},
  {{ key = 'head_oid', label = 'Head', type = 'string' }},
] }}
[landings.enterprise]
extends = 'std.landings.github_pr'
gate = 'gates.enterprise'
[bindings.landing]
'std.workflows.repository_change' = 'landings.enterprise'
"
        )
        .unwrap();
        std::fs::write(path, config).unwrap();
    }
    fn enterprise_origin(&self, destination: &str, source: &str) {
        self.git(
            self.dir.path(),
            &["remote", "set-url", "origin", destination],
        );
        self.git(
            &self.worktree,
            &["remote", "set-url", "--push", "origin", source],
        );
    }
}

#[test]
fn manual_completion_uses_the_inferred_base_through_final_admission() {
    let f = Fixture::new("local", "");
    let config = f.dir.path().join(".trk/config.toml");
    let text = std::fs::read_to_string(&config).unwrap();
    std::fs::write(config, text.replace("base = 'main'\n", "")).unwrap();
    for expected in ["main", "integration"] {
        if expected == "integration" {
            f.git(
                f.dir.path(),
                &[
                    "symbolic-ref",
                    "refs/remotes/origin/HEAD",
                    "refs/remotes/origin/integration",
                ],
            );
        }
        let wait = f.accept();
        assert_eq!(wait["waiting"]["context"]["base"], expected);
    }
}

#[test]
fn final_completion_admission_refuses_drift_after_the_first_head_read() {
    for drift in ["commit", "branch", "dirty"] {
        let f = Fixture::new("local", "");
        let bin = f.dir.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let wrapper = bin.join("git");
        // Return the real result of the first checkout inspection, then
        // change only Git state, not the claim or the directory identity.
        std::fs::write(
            &wrapper,
            r#"#!/bin/sh
set -eu
marker=$(dirname "$0")/drift
case "$*" in
  *"rev-parse --verify HEAD^{commit}")
    if [ -f "$marker" ]; then
        /usr/bin/git "$@"
        mode=$(cat "$marker")
        rm "$marker"
        case "$mode" in
          commit) /usr/bin/git commit -q --allow-empty -m advanced ;;
          branch) /usr/bin/git switch -q -c changed ;;
          dirty) echo modified >> issue ;;
        esac
        exit 0
    fi ;;
esac
exec /usr/bin/git "$@"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(bin.join("drift"), drift).unwrap();
        let output = f
            .command()
            .args([
                "wait",
                &f.id,
                "--gate",
                "local-merged",
                "--reason",
                "land",
                "--json",
            ])
            .output()
            .unwrap();
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!bin.join("drift").exists(), "{drift}: {result}");
        assert!(!output.status.success(), "{drift}: {result}");
        let issue = f.ok(&["show", &f.id]);
        assert_eq!(issue["claim"]["actor"], ACTOR, "{drift}: {result}");
        assert!(issue["waiting"].is_null());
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
    assert_eq!(
        bindings["repository_id"],
        record["accepted"]["repository"]["id"]
    );
    assert_eq!(
        bindings["repository"],
        record["accepted"]["repository"]["git_common_dir"]
    );
    assert!(
        store.read(None, |c| c.issue_revision(&f.id)).unwrap()
            > record["accepted"]["revision"].as_i64().unwrap()
    );
}

#[test]
fn standard_300_session_can_still_land_but_cannot_acquire_new_gates() {
    let f = Fixture::new("local", "test -f issue");
    // Policy fields from `run --print --full` at c1b4794e. Do not derive
    // these pins from the compatibility provider under test.
    let identity = |manifest, kind, name| {
        json!({"identity": {
            "bundle": {"Builtin": {
                "identifier": "builtin:standard@1",
                "version": "sha256:7d190db1cecaecda9add01c7bc9e520f92e4c03cb24af11f29191a60d3cf56a7",
                "binary": "trk/3.0.0",
                "manifest": manifest,
            }},
            "kind": kind, "name": name,
        }})
    };
    let plan = json!({
        "workflow": {"reference": identity("workflows.toml", "Workflow", "repository_change")},
        "landing": {"reference": identity("landings.toml", "Landing", "local_merge")},
        "workspace": {"kind": "issue_worktree", "deliverable": "branch"},
        "landing_kind": "local_merge",
        "gates": {"gates": [
            {"origins": [identity("gates.toml", "Gate", "timer")],
             "definition_fingerprint": "sha256:83f3183bd2fdcc806966e63d86827a2e1d0507c891dcc98f3b68edbef278ce1d"},
            {"origins": [identity("gates.toml", "Gate", "local_merged")],
             "definition_fingerprint": "sha256:cf8b04e7b164b511bf23050f62379ea3f93c28bef9be3873a2e2f9f68cb87b0a"},
        ]},
    });
    f.store()
        .write(ACTOR, false, |c| {
            let claim = c.active_claim(&f.id)?.unwrap();
            c.event(
                Some(&f.id),
                "set",
                json!({"claim": claim.id, "launch_plan": plan}),
            )?;
            Ok(())
        })
        .unwrap();
    // Current exports and unrelated active workflows may already use the new
    // gate. They must remain valid without changing the recorded branch policy.
    let config = f.dir.path().join(".trk/config.toml");
    let mut local = std::fs::read_to_string(&config).unwrap();
    local.push_str(
        r#"
[exports.gates]
ready = "std.gates.blockers-satisfied"
[routes.research]
agent = "std.agents.researcher"
workflow = "workflows.investigate"
[workflows.investigate]
extends = "std.workflows.notes"
gates = ["std.gates.blockers-satisfied"]
"#,
    );
    std::fs::write(&config, &local).unwrap();
    let discovery = f.ok(&["gates", "--issue", &f.id]);
    assert_eq!(discovery["landing"], "landings.local_merge", "{discovery}");
    let names: Vec<_> = discovery["gates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|gate| gate["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["timer", "local-merged"]);
    let accepted = f.accept();
    assert_eq!(
        accepted["waiting"]["definition_fingerprint"],
        plan["gates"]["gates"][1]["definition_fingerprint"]
    );
    std::fs::write(
        &config,
        local.replace("compositions.local", "compositions.github"),
    )
    .unwrap();
    assert!(f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0]["problem"].is_string());
    std::fs::write(config, local).unwrap();
    assert_eq!(f.run()["result"], "passed");
    assert_eq!(f.ok(&["show", &f.id])["state"], "closed");
}

#[test]
fn retained_standard_330_launch_accepts_and_executes_its_original_policy() {
    let f = Fixture::new("local", "test -f issue");
    // Recorded with the released 3.3.0 binary (7f484eae), not the provider under test.
    let origin = |manifest, kind, name| {
        json!({"identity":{
            "bundle":{"Builtin":{
                "identifier":"builtin:standard@1", "binary":"trk/3.3.0", "manifest":manifest,
                "version":"sha256:c4a328cf99c80a986d370d30c06b40f8eaf563c8a40649f677429568d9380fed"
            }},
            "kind":kind, "name":name,
        }})
    };
    let local = "sha256:8975ed75f4fb23dda83f51c2a0c9e6754aa2ef95bea3387ecc1f60d3fb6cdabc";
    let plan = json!({
        "workflow":{"reference":origin("workflows.toml", "Workflow", "repository_change")},
        "landing":{"reference":origin("landings.toml", "Landing", "local_merge")},
        "workspace":{"kind":"issue_worktree","deliverable":"branch"},
        "landing_kind":"local_merge",
        "gates":{"gates":[
            {"origins":[origin("gates.toml","Gate","timer")],
             "definition_fingerprint":"sha256:807a9b4e9cad9319b31faa66e231fb1b24d99b6b308cb4acffb02ffa41eae766"},
            {"origins":[origin("gates.toml","Gate","blockers_satisfied")],
             "definition_fingerprint":"sha256:9380254def2e741cd8a7aaaea0b754a4dfd1ff0c819c5c639fc399c8a16cc919"},
            {"origins":[origin("gates.toml","Gate","local_merged")],"definition_fingerprint":local}
        ]}
    });
    f.store()
        .write(ACTOR, false, |c| {
            let claim = c.active_claim(&f.id)?.unwrap();
            c.event(
                Some(&f.id),
                "set",
                json!({"claim":claim.id,"launch_plan":plan}),
            )?;
            Ok(())
        })
        .unwrap();
    assert_eq!(f.accept()["waiting"]["definition_fingerprint"], local);
    assert_eq!(f.run()["result"], "passed");
    assert_eq!(f.ok(&["show", &f.id])["state"], "closed");
}

#[test]
fn retained_standard_330_custom_read_gate_accepts_its_pinned_wait() {
    let f = Fixture::new("local", "");
    let path = f.dir.path().join(".trk/config.toml");
    let mut config = std::fs::read_to_string(&path).unwrap();
    config.push_str(
        r#"
[bindings.landing]
"std.workflows.repository_change" = "landings.review"
[landings.review]
kind = "external_review"
description = "Review a tracked change"
gate = "gates.ship"
[gates.ship]
purpose = "completion"
description = "Observe ticket"
permissions = ["tickets:read"]
parameters.ticket = { type = "string", required = true, description = "Ticket key" }
display = { fields = [], link_hosts = [] }
receipt = { bindings = ["wait_id","revision","repository","base","head"], evidence = { shipped = "string" }, attestations = ["tickets:read"] }
[gates.ship.handler]
kind = "executable"
protocol = "gate-v1"
argv = ["./tickets"]
brokers."tickets:read".argv = ["./tickets", "observe"]
"#,
    );
    std::fs::write(path, config).unwrap();
    let executable = f.dir.path().join(".trk/tickets");
    std::fs::write(
        &executable,
        r"#!/usr/bin/env python3
import json, sys
r = json.load(sys.stdin)
assert r['inputs'] == {'ticket': 'A'}
c, ex = r['context'], r['execution']
if sys.argv[1:] == ['observe']:
    bindings = dict(wait_id=ex['wait_id'], revision=ex['revision'], repository=c['repository'], base=c['base'], head=c['head'])
    print(json.dumps(dict(bindings=bindings, evidence={'shipped':'A'})))
else:
    proof = ex['capabilities']['tickets:read']
    receipt = dict(bindings=proof['bindings'], attestations=[proof['reference']], evidence={'shipped':dict(type='string', value='A')})
    print(json.dumps(dict(protocol='gate-v1', outcome='satisfied', summary='Ticket shipped', facts={}, receipt=receipt)))
",
    )
    .unwrap();
    std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let pin = f.record_330_launch("ship");
    let accepted = f.ok(&[
        "wait",
        &f.id,
        "--gate",
        "ship",
        "--param",
        r#"ticket="A""#,
        "--reason",
        "Observe ticket",
    ]);
    assert_eq!(accepted["waiting"]["definition_fingerprint"], pin);
    let result = f.run();
    assert_eq!(result["result"], "passed", "{result:#}");
    assert_eq!(f.ok(&["show", &f.id])["state"], "closed");
}

#[test]
fn retained_standard_330_gate_cannot_bypass_a_new_or_inherited_resolver() {
    for gate in ["pr-merged", "enterprise"] {
        let f = Fixture::new("github", "");
        if gate == "enterprise" {
            f.configure_github_host("git.example.test");
        }
        f.record_330_launch(gate);
        let output = f
            .command()
            .args([
                "--json", "wait", &f.id, "--gate", gate, "--param", "pr=42", "--reason", "land",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{gate}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(
            response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("no current read-only resolver"),
            "{gate}: {response}"
        );
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    }
}

#[test]
fn linked_checkout_and_base_keys_survive_aliases_and_cannot_relax_publication() {
    let f = Fixture::new("local", "");
    let config = f.dir.path().join(".trk/config.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    for locks in ["['worktree', 'base']", "[]"] {
        std::fs::write(&config, format!("{original}\n[gates.guarded]\nextends = 'std.gates.local-merged'\nlocks = {locks}\n[landings.guarded]\nextends = 'std.landings.local_merge'\ngate = 'gates.guarded'\n[bindings.landing]\n'std.workflows.repository_change' = 'landings.guarded'\n")).unwrap();
        f.ok(&["wait", &f.id, "--gate", "guarded", "--reason", "land"]);
        let preview = &f.ok(&["queue", "run", &f.id, "--dry-run"])["results"][0];
        assert!(preview["problem"].is_null(), "{preview}");
        let keys = preview["locks"].as_array().unwrap();
        let repo = trk_core::repository::file_identity(&f.dir.path().join(".git")).unwrap();
        assert!(keys.contains(&json!(format!("repository:{repo}"))));
        assert!(!keys.contains(&json!("global")));
        assert_eq!(preview["pool"], "build");
        if locks != "[]" {
            let link = f.home.path().join("alias");
            std::os::unix::fs::symlink(&f.worktree, &link).unwrap();
            let worktree = trk_core::repository::file_identity(&link).unwrap();
            assert!(keys.contains(&json!(format!("repository:{repo}/worktree:{worktree}"))));
            assert!(keys.contains(&json!(format!("repository:{repo}/base:main"))));
        }
    }
    assert_eq!(f.run()["result"], "passed");
    assert_eq!(
        f.git(f.dir.path(), &["rev-parse", "HEAD"]),
        f.git(&f.worktree, &["rev-parse", "HEAD"])
    );
}

#[test]
fn queue_run_overlaps_repositories_and_refills_while_one_verify_is_still_running() {
    use std::io::Write;

    let f = Fixture::new("local", r#"python3 "$HOME/verify.py""#);
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(f.dir.path().join(".trk/config.toml"))
            .unwrap(),
        "\n[queue]\nconcurrency = 4\n[queue.pools]\nbuild = 2"
    )
    .unwrap();
    // Skip the blocked sibling to start the slow repo alongside the first
    // landing. Only refilling the other build slot can release the slow verify.
    std::fs::write(
        f.home.path().join("verify.py"),
        r#"from pathlib import Path
import sys, time

home = Path.home()
# Only a deadlock watchdog. Progress depends entirely on the other verifiers.
deadline = time.monotonic() + 30
def wait_for(marker):
    while not (home / marker).exists():
        if time.monotonic() >= deadline:
            sys.exit("verification timed out waiting for " + marker)
        time.sleep(0.02)

if Path("slow").exists():
    (home / "slow-started").touch()
    wait_for("first-started")
    wait_for("combined")
    wait_for("broken-started")
elif Path("broken").exists():
    (home / "broken-started").touch()
    sys.exit("isolated broken verification")
elif Path("second").exists():
    if Path("issue").read_text() != "bound change":
        sys.exit("missing first publication")
    (home / "combined").touch()
else:
    (home / "first-started").touch()
    wait_for("slow-started")
"#,
    )
    .unwrap();
    let slow_repo = f.home.path().join("slow-repo");
    let broken_repo = f.home.path().join("broken-repo");
    f.init_repo(&slow_repo);
    f.init_repo(&broken_repo);
    let (second, second_tree) = f.claim_branch(f.dir.path(), "second");
    let (slow, slow_tree) = f.claim_branch(&slow_repo, "slow");
    let (broken, _) = f.claim_branch(&broken_repo, "broken");
    let broken_base = f.git(&broken_repo, &["rev-parse", "HEAD"]);
    let first_head = f.git(&f.worktree, &["rev-parse", "HEAD"]);
    let second_head = f.git(&second_tree, &["rev-parse", "HEAD"]);
    let slow_head = f.git(&slow_tree, &["rev-parse", "HEAD"]);

    let store = f.store();
    let order = [
        (&f.id, "P0"),
        (&second, "P1"),
        (&slow, "P2"),
        (&broken, "P3"),
    ];
    let waits = order.map(|(id, priority)| {
        f.ok(&["edit", id, "-p", priority]);
        f.accept_for(id);
        store
            .read(None, |c| Ok(c.accepted_wait(id)?.unwrap().wait_id))
            .unwrap()
    });
    let pass = assert_cmd::Command::from_std(f.command())
        .args(["queue", "run", "--no-gc", "--json"])
        .timeout(std::time::Duration::from_secs(60))
        .assert()
        .success();
    let json: Value = serde_json::from_slice(&pass.get_output().stdout).unwrap();
    let results = json["data"]["results"].as_array().unwrap();
    assert_eq!(results.len(), 4, "{json:#}");
    for id in [&f.id, &second, &slow, &broken] {
        let result = results.iter().find(|r| r["issue"] == *id).unwrap();
        if id == &broken {
            assert_eq!(result["result"], "failed", "{json:#}");
            assert!(
                result["output"]
                    .as_str()
                    .unwrap()
                    .contains("isolated broken verification"),
                "{json:#}"
            );
        } else {
            assert_eq!(result["result"], "passed", "{json:#}");
            assert!(result["output"].is_null(), "{json:#}");
        }
    }
    assert_eq!(f.git(&broken_repo, &["rev-parse", "HEAD"]), broken_base);
    let combined = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    assert_eq!(combined, f.git(&second_tree, &["rev-parse", "HEAD"]));
    assert_eq!(f.git(&slow_repo, &["rev-parse", "HEAD"]), slow_head);
    for (wait, accepted, published) in [
        (&waits[0], &first_head, &first_head),
        (&waits[1], &second_head, &combined),
        (&waits[2], &slow_head, &slow_head),
    ] {
        let record = store
            .read(None, |c| c.latest_gate_result(wait))
            .unwrap()
            .unwrap();
        let record = serde_json::to_value(record).unwrap();
        let receipt = &record["evidence"]["observation"]["receipt"];
        assert_eq!(receipt["bindings"]["wait_id"], *wait);
        let proof = &receipt["evidence"];
        assert_eq!(proof["accepted_oid"]["value"], *accepted);
        assert_eq!(proof["verified_oid"]["value"], *published);
        assert_eq!(proof["published_oid"]["value"], *published);
        if wait == &waits[1] {
            assert_eq!(proof["base_oid"]["value"], first_head);
        }
    }
    assert_eq!(f.ok(&["queue", "list"])["executions"], json!([]));
}

#[test]
fn sole_global_or_build_slot_defers_the_attempt_and_its_timeout() {
    std::thread::scope(|s| {
        s.spawn(|| assert_slot_defers_landing(1, 2, "global_capacity"));
        assert_slot_defers_landing(4, 1, "pool_capacity");
    });
}

fn assert_slot_defers_landing(global: usize, builds: usize, blocker: &str) {
    use std::io::Write;
    use std::time::{Duration, Instant};

    // This is an admission test, not a latency bound on the real landing's
    // Git subprocesses. Give them headroom under parallel test execution.
    const BUDGET_MS: u64 = 10_000;
    let f = Fixture::new("local", r#"python3 "$HOME/verify.py""#);
    let mut config = std::fs::OpenOptions::new()
        .append(true)
        .open(f.dir.path().join(".trk/config.toml"))
        .unwrap();
    writeln!(config, "\n[queue]\nconcurrency = {global}").unwrap();
    let repo = f.home.path().join("other-repo");
    f.init_repo(&repo);
    let (other, other_tree) = f.claim_branch(&repo, "other");
    f.ok(&["edit", &f.id, "-p", "P0"]);
    f.accept_for(&f.id);
    // Only the contender pins the shorter timeout.
    writeln!(
        config,
        "timeout = \"{BUDGET_MS}ms\"\n[queue.pools]\nbuild = {builds}"
    )
    .unwrap();
    f.accept_for(&other);
    std::fs::write(
        f.home.path().join("verify.py"),
        r"from pathlib import Path
import time
release = Path.home() / 'release'
if Path('other').exists():
    assert release.exists(), 'contender started before release'
else:
    (Path.home() / 'entered').touch()
    deadline = time.monotonic() + 45
    while not release.exists():
        assert time.monotonic() < deadline, 'release timed out'
        time.sleep(0.02)
",
    )
    .unwrap();
    std::thread::scope(|s| {
        let run = s.spawn(|| f.ok(&["queue", "run", "--all", "--no-gc"]));
        let deadline = Instant::now() + Duration::from_secs(15);
        while !f.home.path().join("entered").exists() {
            assert!(
                Instant::now() < deadline && !run.is_finished(),
                "{blocker}: holder did not reach verification"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        let held_since = Instant::now();
        std::thread::sleep(Duration::from_millis(BUDGET_MS + 100));
        let store = f.store();
        let (executions, attempts) = store
            .read(None, |c| {
                let executions = c.executions()?;
                let attempts: u64 = store.conn().query_row(
                    "SELECT count(*) FROM event WHERE issue_id = ?1 \
                     AND json_type(payload, '$.gate_attempt') IS NOT NULL",
                    [&other],
                    |row| row.get(0),
                )?;
                Ok((executions, attempts))
            })
            .unwrap();
        let pending = f.ok(&["show", &other]);
        let held_ms = held_since.elapsed().as_millis();
        std::fs::write(f.home.path().join("release"), "").unwrap();
        assert_eq!(executions.len(), 1);
        assert_eq!(executions[0].issue_id, f.id);
        assert_eq!(pending["state"], "waiting");
        let waiting = &pending["waiting"];
        assert_eq!(waiting["schedule"]["timeout_ms"], BUDGET_MS);
        assert_eq!(waiting["admission"]["blockers"][0]["kind"], blocker);
        assert_eq!(
            waiting["admission"]["blockers"][0]["holders"],
            json!([f.id])
        );
        assert_eq!(attempts, 0);
        assert!(waiting["result"].is_null());
        assert!(pending["wake_count"].is_null());

        let pass = run.join().unwrap();
        let results = pass["results"].as_array().unwrap();
        assert_eq!(results.len(), 2, "{pass}");
        for (id, primary, worktree) in [
            (&f.id, f.dir.path(), f.worktree.as_path()),
            (&other, repo.as_path(), other_tree.as_path()),
        ] {
            let result = results.iter().find(|r| r["issue"] == *id).unwrap();
            assert_eq!(result["result"], "passed", "{blocker}: {pass}");
            assert_eq!(
                f.git(primary, &["rev-parse", "HEAD"]),
                f.git(worktree, &["rev-parse", "HEAD"]),
                "{blocker}: {id} did not land"
            );
            if id == &other {
                eprintln!(
                    "{blocker}: contender held for at least {held_ms} ms, \
                     then landed in {} ms (budget {BUDGET_MS} ms)",
                    result["duration_ms"]
                );
            }
        }
    });
}

// Browser and provider run only against the independent fixture. A single
// finite pass, not a supervisor, owns all five due gates.
#[test]
fn dashboard_parallel_queue() {
    use std::fs;
    use std::io::Write;
    if std::env::var_os("TRK_TEST_BROWSER").is_none() {
        return;
    }

    let f = Fixture::new("github", r#"python3 "$HOME/verify.py""#);
    let home = f.home.path();
    let root = f.dir.path();
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(root.join(".trk/config.toml"))
            .unwrap(),
        r#"
[queue]
concurrency = 5
[queue.pools]
build = 2
github = 1
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{{name}}"]
send = ["/usr/bin/true", "{{name}}", "{{text}}"]"#
    )
    .unwrap();
    fs::write(
        home.join("verify.py"),
        r"from pathlib import Path
import time
home = Path.home()
name = next(n for n in ['second', 'first', 'independent', 'contender'] if Path(n).exists())
(home / (name + '.entered')).touch()
deadline = time.monotonic() + 35
while not (home / (name + '.release')).exists() and not (home / 'finish').exists():
    assert time.monotonic() < deadline, name
    time.sleep(0.02)
",
    )
    .unwrap();
    let branch = |repo: &str, name: &str, title: &str, priority: &str, gate: &str| {
        let path = home.join(repo);
        if !path.exists() {
            f.init_repo(&path);
            fs::write(path.join(".git/info/exclude"), "/.trk/\n").unwrap();
            fs::create_dir(path.join(".trk")).unwrap();
            let config = if gate == "local-merged" {
                "schema = 2\nuse = 'std.compositions.local'\n[imports]\nstd = 'builtin:standard@1'\n"
            } else {
                r#"schema = 2
[imports]
std = "builtin:standard@1"
[gates.guarded]
extends = "std.gates.local-merged"
locks = ["resource:production_release_artifact_registry_exclusive_publication"]
[landings.guarded]
extends = "std.landings.local_merge"
gate = "gates.guarded"
[bindings.landing]
"std.workflows.repository_change" = "landings.guarded"
"#
            };
            fs::write(path.join(".trk/config.toml"), config).unwrap();
        }
        let (id, _) = f.claim_branch(&path, name);
        f.ok(&["edit", &id, "-p", priority, "-t", title]);
        f.ok(&["wait", &id, "--gate", gate, "--reason", "Land revision"]);
        id
    };
    let first = branch("harbor", "first", "Publish departures", "P0", "guarded");
    let second = branch("harbor", "second", "Update departures", "P1", "guarded");
    let contender = branch("inland", "contender", "Publish arrivals", "P2", "guarded");
    let independent = branch(
        "routing",
        "independent",
        "Land routing fix",
        "P0",
        "local-merged",
    );
    f.github_snapshot("OPEN", "UNKNOWN", None);
    fs::write(root.join("bin/hold"), "").unwrap();
    f.ok(&["edit", &f.id, "-p", "P0", "-t", "Check pull request"]);
    f.accept_github();
    let timer = f.deadline_claim();
    f.ok(&[
        "wait",
        &timer,
        "--gate",
        "timer",
        "--param",
        "after=\"1h\"",
        "--reason",
        "Cooldown",
    ]);

    f.ok(&["server", "start"]);
    let status = f.ok(&["server", "status"]);
    let pass = f
        .command()
        .args(["queue", "run", "--no-gc", "--json"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let browser = Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/queue-smoke.mjs"))
        .current_dir(root)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap())
        .env("HOME", home)
        .env("TMPDIR", home)
        .args([
            status["origin"].as_str().unwrap(),
            &first,
            &second,
            &independent,
            &contender,
            &f.id,
            &timer,
        ])
        .status();
    fs::write(home.join("finish"), "").unwrap();
    fs::write(root.join("bin/release"), "").unwrap();
    let result = pass.wait_with_output().unwrap();
    f.ok(&["server", "stop"]);
    assert!(result.status.success(), "{result:?}");
    let output: Value = serde_json::from_slice(&result.stdout).unwrap();
    for row in output["data"]["results"].as_array().unwrap() {
        assert_eq!(
            row["result"],
            if row["issue"] == f.id {
                "retry"
            } else {
                "passed"
            },
            "{row}"
        );
    }
    assert!(browser.unwrap().success());
    for (repo, file) in [
        ("harbor", "first"),
        ("harbor", "second"),
        ("routing", "independent"),
        ("inland", "contender"),
    ] {
        assert!(home.join(repo).join(file).exists());
    }
}

impl Fixture {
    fn deadline_claim(&self) -> String {
        let timer = self.ok(&[
            "create",
            "Deadline",
            "--type",
            "research",
            "--field",
            "question=when",
            "--field",
            "scope=deadline",
        ])["id"]
            .as_str()
            .unwrap()
            .to_owned();
        self.store()
            .write(ACTOR, false, |c| {
                c.claim(
                    &timer,
                    ClaimOpts {
                        terminal: Some("deadline".into()),
                        launcher: Some("fixture".into()),
                        host: trk_core::system::hostname().map(str::to_owned),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        timer
    }
}

#[test]
fn server_admits_later_pr_and_timer_while_a_provider_is_blocked() {
    use std::io::Write;
    use std::time::{Duration, Instant};
    let f = Fixture::new("github", "");
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .open(f.dir.path().join(".trk/config.toml"))
            .unwrap(),
        r#"
[queue]
concurrency = 3
[queue.pools]
github = 2
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{{name}}"]
send = ["/usr/bin/true", "{{name}}", "{{text}}"]
send_delay = 0"#
    )
    .unwrap();
    let (slow, slow_path) = f.claim_branch(f.dir.path(), "slow");
    let (another, another_path) = f.claim_branch(f.dir.path(), "another");
    let timer = f.deadline_claim();
    f.github_snapshot("OPEN", "UNKNOWN", None);
    let block = |id: &str, path: &Path, number: i64| {
        let bin = f.dir.path().join("bin");
        let mut snapshot: Value =
            serde_json::from_slice(&std::fs::read(bin.join("snapshot.json")).unwrap()).unwrap();
        let pr = &mut snapshot["repository"]["pullRequest"];
        pr["number"] = json!(number);
        pr["id"] = json!(format!("PR_{number}"));
        pr["url"] = json!(format!("https://github.com/owner/repo/pull/{number}"));
        pr["headRefName"] = json!(format!("trk/{id}"));
        pr["headRef"]["name"] = json!(format!("trk/{id}"));
        pr["headRefOid"] = json!(f.git(path, &["rev-parse", "HEAD"]));
        std::fs::write(bin.join(format!("{number}.json")), snapshot.to_string()).unwrap();
        f.ok(&[
            "wait",
            id,
            "--gate",
            "pr-merged",
            "--param",
            &format!("pr={number}"),
            "--reason",
            "Blocked provider",
        ])
    };
    let until = |ready: &dyn Fn() -> bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ready() {
            assert!(Instant::now() < deadline, "{}", f.ok(&["queue", "list"]));
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    block(&slow, &slow_path, 43);
    f.ok(&["queue", "start", "--no-gc"]);
    until(&|| f.dir.path().join("bin/slow-read").exists());
    f.accept_github();
    until(&|| {
        f.ok(&["show", &f.id])["waiting"]["result"]["evidence"]["observation"]["outcome"]
            == "pending"
    });
    block(&another, &another_path, 44);
    until(&|| {
        std::fs::read_to_string(f.dir.path().join("bin/slow-read"))
            .unwrap()
            .lines()
            .count()
            == 2
    });
    f.ok(&[
        "wait",
        &timer,
        "--gate",
        "timer",
        "--param",
        "after=\"1ms\"",
        "--reason",
        "Deadline",
    ]);
    until(&|| f.ok(&["show", &timer])["state"] == "claimed");
    until(&|| {
        std::fs::read_to_string(f.dir.path().join(".trk/queue.log"))
            .unwrap()
            .contains(&timer)
    });
    let schedule = f.ok(&["queue", "schedule"]);
    let running = schedule["running"].as_array().unwrap();
    assert_eq!(running.len(), 2, "{schedule}");
    for id in [&slow, &another] {
        assert!(running.iter().any(|r| r["issue"] == *id));
    }
    let log = std::fs::read_to_string(f.dir.path().join(".trk/queue.log")).unwrap();
    assert!(log.contains(&timer) && log.contains(&f.id), "{log}");
    let groups = f
        .store()
        .read(None, |c: &trk_core::Ctx<'_>| c.executions())
        .unwrap();
    assert_ne!(groups[0].pgid, groups[1].pgid);
    assert_eq!(f.ok(&["queue", "run", "--all"])["busy"], true);
    f.ok(&["queue", "stop"]);
    for e in groups {
        assert_eq!(
            trk_core::system::group_liveness(e.pgid.unwrap()),
            trk_core::system::Liveness::Gone
        );
        assert!(f.ok(&["show", &e.issue_id])["waiting"]["result"].is_null());
    }
    assert_eq!(f.ok(&["queue", "list"])["executions"], json!([]));
}

#[test]
fn forced_server_restart_recovers_publication_without_repeating_verification_or_merge() {
    use std::io::Write;
    use std::time::{Duration, Instant};

    let f = Fixture::new("local", "echo verify >> \"$HOME/verified\"");
    let head = f.git(&f.worktree, &["rev-parse", "HEAD"]);
    f.accept();
    let wait = f
        .store()
        .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap().wait_id))
        .unwrap();
    // Pause *after* the real fast-forward but before its acknowledgement.
    // The gate's own publication journal, not the shim, must prove recovery.
    let bin = f.dir.path().join("bin");
    std::fs::create_dir(&bin).unwrap();
    writeln!(
        std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(f.dir.path().join(".git/info/exclude"))
            .unwrap(),
        "\n/bin/"
    )
    .unwrap();
    let git = bin.join("git");
    std::fs::write(
        &git,
        r#"#!/bin/sh
set -e
PATH=${PATH#*:} git "$@"
case " $* " in
  *" merge --ff-only "*)
    echo published >> "$HOME/published"
    sleep 20 ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o755)).unwrap();
    let until = |ready: &dyn Fn() -> bool| {
        let start = Instant::now();
        while !ready() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{}",
                f.ok(&["show", &f.id])
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    };
    f.ok(&["queue", "start", "--no-gc"]);
    let published = f.home.path().join("published");
    until(&|| published.exists());
    assert_eq!(f.ok(&["queue", "run", "--no-gc"])["busy"], true);
    // Interrupt the acknowledgement to exercise journal recovery. A
    // graceful stop would let the gate finish and leave nothing to recover.
    f.ok(&["server", "stop", "--force"]);
    let parked = f.ok(&["queue", "list"])["executions"][0].clone();
    assert_eq!(parked["wait_id"], wait);
    assert_eq!(parked["phase"], "reconcile");
    assert!(parked["pgid"].is_null());
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(f.ok(&["queue", "list"])["issues"][0]["id"], f.id);
    assert!(
        f.store()
            .read(None, |c| c.latest_gate_result(&wait))
            .unwrap()
            .is_none()
    );
    f.git(
        &f.worktree,
        &["commit", "--allow-empty", "-m", "not accepted"],
    );
    f.ok(&["server", "start"]);
    // Closure commits before the queue finishes delivery and releases its
    // execution. Require both within the same recovery deadline.
    until(&|| {
        f.ok(&["show", &f.id])["state"] == "closed"
            && f.ok(&["queue", "list"])["executions"] == json!([])
    });
    let record = f
        .store()
        .read(None, |c| c.latest_gate_result(&wait))
        .unwrap()
        .unwrap();
    let record = serde_json::to_value(record).unwrap();
    let receipt = &record["evidence"]["observation"]["receipt"];
    assert_eq!(receipt["bindings"]["wait_id"], wait);
    assert_eq!(receipt["evidence"]["published_oid"]["value"], head);
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), head);
    assert_eq!(std::fs::read_to_string(published).unwrap(), "published\n");
    assert_eq!(
        std::fs::read_to_string(f.home.path().join("verified")).unwrap(),
        "verify\n"
    );
    assert_eq!(f.ok(&["queue", "list"])["executions"], json!([]));
}

#[test]
fn another_checkout_with_the_expected_branch_is_not_an_eligible_worktree() {
    let f = Fixture::new("local", "");
    let other = Fixture::new("local", "");
    let path = f.worktree.to_str().unwrap();
    f.git(f.dir.path(), &["worktree", "move", path, ".trk/original"]);
    other.git(
        other.dir.path(),
        &["worktree", "add", "-b", &format!("trk/{}", f.id), path],
    );
    let output = f
        .command()
        .args([
            "--json",
            "wait",
            &f.id,
            "--gate",
            "local-merged",
            "--reason",
            "Land",
        ])
        .output()
        .unwrap();
    assert!(!output.status.success(), "{output:?}");
    assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
}

#[test]
fn replacement_at_the_accepted_worktree_path_cannot_publish() {
    let f = Fixture::new("local", "touch \"$HOME/verified\"");
    f.accept();
    let path = f.worktree.to_str().unwrap();
    f.git(f.dir.path(), &["worktree", "move", path, ".trk/original"]);
    f.git(&f.dir.path().join(".trk/original"), &["switch", "--detach"]);
    f.git(
        f.dir.path(),
        &["worktree", "add", path, &format!("trk/{}", f.id)],
    );
    let result = f.run();
    assert_eq!(result["result"], "failed", "{result}");
    assert!(!f.home.path().join("verified").exists());
    assert!(!f.dir.path().join("issue").exists());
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
        if composition == "github" {
            f.github_snapshot("OPEN", "UNKNOWN", None);
        }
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
    std::fs::write(&handler, r"#!/usr/bin/env python3
import json,sys
r=json.load(sys.stdin)
bindings={k:r['context'][k] for k in ('repository_id','repository','base','head')}
bindings.update({k:r['execution'][k] for k in ('wait_id','revision')})
facts={k:{'type':'string','value':'published'} for k in ('stage','base_oid','verified_oid','published_oid')}
evidence={k:{'type':'string','value':'forged'} for k in ('accepted_oid','base_oid','verified_oid','published_oid','operation_id','verification')}
print(json.dumps({'protocol':'gate-v1','outcome':'satisfied','summary':'forged success','facts':facts,'receipt':{'bindings':bindings,'evidence':evidence,'attestations':['forged']}}))
").unwrap();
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
fn github_worker_wait_allows_another_launch_and_merges_need_no_slot() {
    let mut f = Fixture::new("github", "");
    let config = f.dir.path().join(".trk/config.toml");
    let mut text = std::fs::read_to_string(&config).unwrap();
    text.push_str(
        r#"
[capacity]
slots = 1
[workers.pool]
slots = 1
query = "type=change"
[launcher]
use = ["fixture"]
[launcher.profiles.fixture]
start = ["/usr/bin/true"]
exists = ["/usr/bin/true", "{name}"]
send = ["/usr/bin/true", "{name}", "{text}"]
send_delay = 0
[compute]
default = "compute.fixture"
[compute.profiles.fixture]
harness = "harnesses.fixture"
[harnesses.fixture]
command = "/usr/bin/true"
args = []
tool_policy = { unrestricted = [] }
integrations = []
briefing = "arg"
"#,
    );
    std::fs::write(config, text).unwrap();
    let launch = |f: &Fixture, title| {
        let id = f.ok(&[
            "create",
            "--repo",
            ".",
            title,
            "--type",
            "change",
            "--field",
            "scope=land bound revision",
            "--field",
            "acceptance_criteria=verify exact revision",
        ]);
        let tick = f.ok(&["worker", "tick", "pool"]);
        assert_eq!(tick["results"][0]["issue"], id["id"]);
        assert_eq!(tick["results"][0]["status"], "started");
        tick["results"][0]["data"].clone()
    };
    let first = launch(&f, "Await human PR merge");
    f.id = first["issue"].as_str().unwrap().into();
    f.worktree = PathBuf::from(first["worktree"].as_str().unwrap());
    std::fs::write(f.worktree.join("change"), "ready").unwrap();
    f.git(&f.worktree, &["add", "change"]);
    f.git(&f.worktree, &["commit", "-m", "Submitted change"]);
    f.github_snapshot("OPEN", "UNKNOWN", None);
    f.ok(&[
        "wait",
        &f.id,
        "--as",
        first["actor"].as_str().unwrap(),
        "--gate",
        "pr-merged",
        "--param",
        "pr=42",
        "-r",
        "Await human merge",
    ]);
    let second = launch(&f, "Use idle capacity");
    assert_eq!(f.run()["result"], "retry");
    f.github_snapshot("MERGED", "UNKNOWN", None);
    assert_eq!(f.run()["result"], "passed");
    assert_eq!(f.ok(&["show", &f.id])["state"], "closed");
    let active = f.ok(&["show", second["issue"].as_str().unwrap()]);
    assert_eq!(active["claim"]["run_id"], second["run_id"]);
}

#[test]
fn github_unknown_status_is_visible_until_authenticated_merge_completes() {
    let f = Fixture::new("github", "");
    f.github_snapshot("OPEN", "UNKNOWN", None);
    let before = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    let discovery = f.ok(&["gates", "--issue", &f.id]);
    let selected = discovery["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| gate["reference"] == "std.gates.pr-merged")
        .unwrap();
    assert_eq!(selected["completion_policy"], "pr_level");
    assert!(!f.dir.path().join("bin/admissions.jsonl").exists());
    f.accept_github();
    assert!(f.dir.path().join("bin/admissions.jsonl").exists());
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
    let evidence = &completed["receipt"]["evidence"];
    assert_eq!(
        evidence["accepted_oid"]["value"],
        evidence["head_oid"]["value"]
    );
    assert_eq!(evidence["head_changed"]["value"], false);
    assert_eq!(evidence["completion_policy"]["value"], "pr_level");
    assert_eq!(completed["facts"]["accepted_oid"], evidence["accepted_oid"]);
    assert_eq!(completed["facts"]["head_changed"], evidence["head_changed"]);
    assert_eq!(
        completed["facts"]["completion_policy"],
        evidence["completion_policy"]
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

#[test]
fn enterprise_remotes_bind_host_and_same_host_forks_for_observation_and_display() {
    for (host, destination, source) in [
        (
            "github.corp.example",
            "https://github.corp.example/owner/repo.git",
            "https://github.corp.example/fork/repo.git",
        ),
        (
            "github.corp.example",
            "git@github.corp.example:owner/repo.git",
            "git@github.corp.example:fork/repo.git",
        ),
        (
            "github.corp.example",
            "ssh://git@github.corp.example/owner/repo.git",
            "ssh://git@github.corp.example/fork/repo.git",
        ),
        (
            "tenant.ghe.com",
            "https://tenant.ghe.com/owner/repo.git",
            "git@tenant.ghe.com:fork/repo.git",
        ),
    ] {
        let f = Fixture::new("github", "");
        f.configure_github_host(host);
        f.enterprise_origin(destination, source);
        f.github_snapshot_on(host, "fork/repo", "OPEN", "MERGEABLE", Some("SUCCESS"));
        f.ok(&[
            "wait",
            &f.id,
            "--gate",
            "enterprise",
            "--param",
            "pr=42",
            "--reason",
            "observe",
        ]);
        let accepted = f
            .store()
            .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap()))
            .unwrap();
        let trk_core::waits::WaitPayload::Gated { gate } = &accepted.payload else {
            panic!("expected gated wait")
        };
        assert_eq!(
            gate.context["provider"],
            json!({"host":host,"repository":"owner/repo","head_repository":"fork/repo"})
        );
        assert_eq!(gate.display.link_hosts, [host]);
        assert_eq!(gate.context["completion_policy"], "pr_level");
        assert_eq!(
            gate.context["display_fields"],
            json!({
                "state": "string", "mergeability": "string", "head_ci": "string",
                "unresolved_threads": "integer", "head_oid": "string",
            })
        );
        assert!(!f.dir.path().join("bin/requests.jsonl").exists());
        // Changing either remote after acceptance cannot redirect a broker.
        f.enterprise_origin(
            "https://untrusted.example/other/repo.git",
            "git@untrusted.example:other/repo.git",
        );
        assert_eq!(f.run()["result"], "retry");
        let shown = f.ok(&["show", &f.id]);
        let observation = &shown["waiting"]["result"]["evidence"]["observation"];
        let link = format!("https://{host}/owner/repo/pull/42");
        assert_eq!(observation["primary_link"]["url"], link);
        let output = f
            .command()
            .args(["--format", "pretty", "--no-color", "show", &f.id])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8(output.stdout).unwrap().contains(&link));
        f.github_snapshot_on(host, "fork/repo", "MERGED", "MERGEABLE", Some("SUCCESS"));
        assert_eq!(f.run()["result"], "passed");
        let shown = f.ok(&["show", &f.id]);
        let evidence = &shown["gate_result"]["evidence"]["observation"]["receipt"]["evidence"];
        assert_eq!(evidence["completion_policy"]["value"], "pr_level");
        assert_eq!(evidence["head_changed"]["value"], false);
    }
}

#[test]
fn unconfigured_mismatched_and_malformed_hosts_are_rejected_without_provider_calls() {
    for (configured, destination, source) in [
        (
            None,
            "https://github.corp.example/owner/repo.git",
            "git@github.corp.example:owner/repo.git",
        ),
        (
            Some("github.corp.example"),
            "https://github.com/owner/repo.git",
            "git@github.com:owner/repo.git",
        ),
        (
            Some("github.corp.example"),
            "https://github.corp.example/owner/repo.git",
            "git@other.example:owner/repo.git",
        ),
        (
            Some("github.corp.example"),
            "https://github.corp.example@other.example/owner/repo.git",
            "git@github.corp.example:owner/repo.git",
        ),
        (
            Some("github.corp.example"),
            "https://github.corp.example:443/owner/repo.git",
            "git@github.corp.example:owner/repo.git",
        ),
    ] {
        let f = Fixture::new("github", "");
        if let Some(host) = configured {
            f.configure_github_host(host);
        }
        f.enterprise_origin(destination, source);
        f.github_snapshot("OPEN", "MERGEABLE", Some("SUCCESS"));
        let gate = if configured.is_some() {
            "enterprise"
        } else {
            "pr-merged"
        };
        let output = f
            .command()
            .args([
                "--json", "wait", &f.id, "--gate", gate, "--param", "pr=42", "--reason", "observe",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{destination}, {source}");
        assert!(!f.dir.path().join("bin/admissions.jsonl").exists());
        assert!(!f.dir.path().join("bin/requests.jsonl").exists());
        assert_eq!(f.ok(&["show", &f.id])["state"], "claimed");
    }
}

#[test]
fn enterprise_wait_inputs_cannot_replace_trusted_host_repository_branch_or_commit() {
    let f = Fixture::new("github", "");
    f.configure_github_host("github.corp.example");
    f.enterprise_origin(
        "https://github.corp.example/owner/repo.git",
        "git@github.corp.example:fork/repo.git",
    );
    f.github_snapshot_on(
        "github.corp.example",
        "fork/repo",
        "OPEN",
        "MERGEABLE",
        Some("SUCCESS"),
    );
    for param in [
        "host=\"other.example\"",
        "repository=\"other/repo\"",
        "head_repository=\"other/repo\"",
        "base=\"other\"",
        "head=\"other\"",
        "head_oid=\"other\"",
        "completion_policy=\"strict_ancestry\"",
        "display_fields={}",
    ] {
        let output = f
            .command()
            .args([
                "--json",
                "wait",
                &f.id,
                "--gate",
                "enterprise",
                "--param",
                "pr=42",
                "--param",
                param,
                "--reason",
                "observe",
            ])
            .output()
            .unwrap();
        assert!(!output.status.success(), "{param}");
    }
    assert!(!f.dir.path().join("bin/admissions.jsonl").exists());
    assert!(!f.dir.path().join("bin/requests.jsonl").exists());
}

#[test]
fn pr_identity_is_required_before_preview_or_wait_and_provider_failure_is_not_absence() {
    let f = Fixture::new("github", "");
    f.github_snapshot("OPEN", "UNKNOWN", None);
    let bin = f.dir.path().join("bin");
    let path = bin.join("snapshot.json");
    let original: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let wait = [
        "wait",
        &f.id,
        "--gate",
        "pr-merged",
        "--param",
        "pr=42",
        "--reason",
        "observe",
    ];
    let refuse = |preview: bool, reason: &str| {
        let mut command = f.command();
        command.arg("--json").args(wait);
        if preview {
            command.arg("--dry-run");
        }
        let output = command.output().unwrap();
        assert!(!output.status.success(), "{reason}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        let error = &response["error"];
        assert_eq!(error["reason"], reason, "{response}");
        if reason == "PR_SOURCE_MISMATCH" {
            assert!(error["hint"].as_str().unwrap().contains(&format!(
                "trk adopt {} --pr https://github.com/owner/repo/pull/42 --dry-run",
                f.id
            )));
            assert_eq!(error["expected"]["branch"], format!("trk/{}", f.id));
        }
        let issue = f.ok(&["show", &f.id]);
        assert_eq!(issue["state"], "claimed");
        assert!(issue["waiting"].is_null());
    };
    for (field, value, reason) in [
        ("headRefName", json!("feature/other"), "PR_SOURCE_MISMATCH"),
        (
            "headRepository",
            json!({"nameWithOwner": "other/repo"}),
            "PR_SOURCE_MISMATCH",
        ),
        ("baseRefName", json!("other"), "PR_BASE_MISMATCH"),
        (
            "repository",
            json!({"nameWithOwner": "owner/other"}),
            "PR_DESTINATION_MISMATCH",
        ),
        ("number", json!(41), "PR_IDENTITY_MISMATCH"),
        (
            "url",
            json!("https://other.example/owner/repo/pull/42"),
            "PR_IDENTITY_MISMATCH",
        ),
        ("headRef", Value::Null, "PR_HEAD_MISSING"),
        ("headRepository", Value::Null, "PR_HEAD_MISSING"),
        ("headRefOid", json!("malformed"), "PR_HEAD_MISSING"),
        ("state", json!("CLOSED"), "PR_CLOSED"),
    ] {
        let mut snapshot = original.clone();
        let pr = &mut snapshot["repository"]["pullRequest"];
        if field == "headRefName" {
            pr["headRef"]["name"] = value.clone();
        }
        pr[field] = value;
        std::fs::write(&path, snapshot.to_string()).unwrap();
        if field == "headRefName" {
            refuse(true, reason);
        }
        refuse(false, reason);
    }
    std::fs::write(&path, original.to_string()).unwrap();
    std::fs::write(bin.join("denied"), "").unwrap();
    refuse(true, "PR_LOOKUP_FAILED");
    refuse(false, "PR_LOOKUP_FAILED");
    assert!(!bin.join("requests.jsonl").exists());
}

#[test]
fn enterprise_observations_still_enforce_repository_branch_and_commit_bindings() {
    for field in [
        "repository",
        "headRepository",
        "baseRefName",
        "headRefName",
        "headRefOid",
    ] {
        let f = Fixture::new("github", "");
        f.configure_github_host("github.corp.example");
        f.enterprise_origin(
            "https://github.corp.example/owner/repo.git",
            "git@github.corp.example:fork/repo.git",
        );
        f.github_snapshot_on(
            "github.corp.example",
            "fork/repo",
            "OPEN",
            "MERGEABLE",
            Some("SUCCESS"),
        );
        let path = f.dir.path().join("bin/snapshot.json");
        let mut snapshot: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        snapshot["repository"]["pullRequest"][field] = match field {
            "repository" | "headRepository" => json!({"nameWithOwner":"other/repo"}),
            "headRefOid" => json!("not-a-commit"),
            _ => json!("other"),
        };
        f.ok(&[
            "wait",
            &f.id,
            "--gate",
            "enterprise",
            "--param",
            "pr=42",
            "--reason",
            "observe",
        ]);
        // The provider can change after admission; the broker must still
        // independently validate identity when producing evidence.
        std::fs::write(path, snapshot.to_string()).unwrap();
        assert_eq!(f.run()["result"], "failed", "{field}");
        assert_eq!(f.ok(&["show", &f.id])["state"], "open");
    }
}

#[test]
fn direct_chat_supersedes_completion_wait_and_rebinds_the_revised_head() {
    use trk_core::execution::Kind;
    use trk_core::waits::WaitPayload;

    let agent = "agent:omp:waiting-for-review";
    for (composition, gate) in [("github", "pr-merged"), ("local", "local-merged")] {
        let f = Fixture::new(composition, "touch unexpected-verification");
        let base = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
        f.ok(&["release", &f.id]);
        f.ok(&[
            "claim",
            &f.id,
            "--as",
            agent,
            "--worktree",
            f.worktree.to_str().unwrap(),
        ]);
        let mut wait = vec![
            "wait",
            f.id.as_str(),
            "--as",
            agent,
            "--gate",
            gate,
            "--reason",
            "Land the review revision",
        ];
        if composition == "github" {
            f.github_snapshot("OPEN", "MERGEABLE", Some("SUCCESS"));
            wait.extend(["--param", "pr=42"]);
        }
        f.ok(&wait);
        let accepted = || {
            f.store()
                .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap()))
                .unwrap()
        };
        let old_wait = accepted();
        let WaitPayload::Gated { gate: old_gate } = &old_wait.payload else {
            panic!("expected gated wait");
        };
        let old_head = f.git(&f.worktree, &["rev-parse", "HEAD"]);
        assert_eq!(old_gate.context["head_oid"], old_head);

        // Test the durable reservation separately from the live queue lock:
        // the coordinator may have released the latter before execution ends.
        let mut store = f.store();
        let held = store
            .write(ACTOR, false, |c| {
                c.reserve_execution(&f.id, Kind::Gate, Some(&old_wait))
            })
            .unwrap();
        let message = "  Please fix the review feedback.\nThen wait again.  ";
        let reply = [
            "resume",
            f.id.as_str(),
            "--as",
            agent,
            "--chat-reply",
            "--message",
            message,
        ];
        let refused = f.command().arg("--json").args(reply).output().unwrap();
        let error = serde_json::from_slice::<Value>(&refused.stdout).unwrap();
        assert_eq!(refused.status.code(), Some(4), "{error}");
        assert_eq!(error["error"]["code"], "invalid_state");
        assert_eq!(
            error["error"]["message"],
            "waiting queue is busy; resume refused"
        );
        assert_eq!(accepted().wait_id, old_wait.wait_id);
        store.write(ACTOR, false, |c| held.release(c)).unwrap();

        let resumed = f.ok(&reply);
        assert_eq!(resumed["message"], message);
        assert_eq!(resumed["actor"], agent);
        assert_eq!(resumed["delivered"], false);
        let shown = f.ok(&["show", &f.id]);
        assert_eq!(shown["state"], "claimed");
        assert!(shown["waiting"].is_null());
        assert!(shown["gate_result"].is_null());
        assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), base);
        assert!(!f.dir.path().join("bin/requests.jsonl").exists());
        assert!(!f.worktree.join("unexpected-verification").exists());

        f.git(
            &f.worktree,
            &["commit", "--allow-empty", "-m", "Address PR feedback"],
        );
        let revised = f.git(&f.worktree, &["rev-parse", "HEAD"]);
        assert_ne!(revised, old_head);
        f.ok(&wait);
        let new_wait = accepted();
        let WaitPayload::Gated { gate: new_gate } = &new_wait.payload else {
            panic!("expected new gated wait");
        };
        assert_ne!(old_wait.wait_id, new_wait.wait_id);
        assert_eq!(new_gate.context["head_oid"], revised);
        assert_eq!(new_wait.original_claim.unwrap().id, resumed["claim"]);
    }
}

#[test]
fn github_rebased_pr_completes_only_under_the_accepted_pr_level_policy() {
    for strict in [false, true] {
        let f = Fixture::new("github", "");
        if strict {
            let path = f.dir.path().join(".trk/config.toml");
            let mut config = std::fs::read_to_string(&path).unwrap();
            config.push_str(
                "\n[gates.strict]\nextends = 'std.gates.pr-merged'\ncompletion_policy = 'strict_ancestry'\n\
                 [landings.strict]\nextends = 'std.landings.github_pr'\ngate = 'gates.strict'\n\
                 [bindings.landing]\n'std.workflows.repository_change' = 'landings.strict'\n",
            );
            std::fs::write(path, config).unwrap();
        }
        let policy = if strict {
            "strict_ancestry"
        } else {
            "pr_level"
        };
        f.github_snapshot("OPEN", "MERGEABLE", Some("SUCCESS"));
        f.ok(&[
            "wait",
            &f.id,
            "--gate",
            if strict { "strict" } else { "pr-merged" },
            "--param",
            "pr=42",
            "--reason",
            "observe rebased PR",
        ]);
        let accepted = f
            .store()
            .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap()))
            .unwrap();
        let trk_core::waits::WaitPayload::Gated { gate } = &accepted.payload else {
            panic!("expected gated wait")
        };
        let accepted_oid = f.git(&f.worktree, &["rev-parse", "HEAD"]);
        assert_eq!(gate.context["head_oid"], accepted_oid);
        assert_eq!(gate.context["completion_policy"], policy);
        std::fs::write(f.dir.path().join("upstream"), "new upstream change").unwrap();
        f.git(f.dir.path(), &["add", "upstream"]);
        f.git(f.dir.path(), &["commit", "-m", "advance upstream"]);
        f.git(&f.worktree, &["rebase", "main"]);
        let final_oid = f.git(&f.worktree, &["rev-parse", "HEAD"]);
        assert_ne!(accepted_oid, final_oid);
        f.github_snapshot("MERGED", "MERGEABLE", Some("SUCCESS"));
        assert_eq!(f.run()["result"], if strict { "failed" } else { "passed" });
        let shown = f.ok(&["show", &f.id]);
        assert_eq!(shown["state"], if strict { "open" } else { "closed" });
        let observation = &shown["gate_result"]["evidence"]["observation"];
        assert_eq!(observation["facts"]["accepted_oid"]["value"], accepted_oid);
        assert_eq!(observation["facts"]["head_oid"]["value"], final_oid);
        assert_eq!(observation["facts"]["head_changed"]["value"], true);
        assert_eq!(observation["facts"]["completion_policy"]["value"], policy);
        if strict {
            assert_eq!(observation["outcome"], "needs_attention");
            assert!(observation["receipt"].is_null());
        } else {
            let evidence = &observation["receipt"]["evidence"];
            assert_eq!(evidence["accepted_oid"]["value"], accepted_oid);
            assert_eq!(evidence["head_oid"]["value"], final_oid);
            assert_eq!(evidence["head_changed"]["value"], true);
            assert_eq!(evidence["completion_policy"]["value"], policy);
        }
    }
}

#[test]
fn changing_completion_policy_revokes_execution_without_rewriting_accepted_context() {
    let f = Fixture::new("github", "");
    f.configure_github_host("github.com");
    let path = f.dir.path().join(".trk/config.toml");
    let config = std::fs::read_to_string(&path).unwrap().replace(
        "[gates.enterprise]",
        "[gates.enterprise]\ncompletion_policy = 'pr_level'",
    );
    std::fs::write(&path, &config).unwrap();
    f.github_snapshot("MERGED", "MERGEABLE", Some("SUCCESS"));
    f.ok(&[
        "wait",
        &f.id,
        "--gate",
        "enterprise",
        "--param",
        "pr=42",
        "--reason",
        "observe",
    ]);
    std::fs::write(
        &path,
        config.replace(
            "completion_policy = 'pr_level'",
            "completion_policy = 'strict_ancestry'",
        ),
    )
    .unwrap();
    let accepted = f
        .store()
        .read(None, |c| Ok(c.accepted_wait(&f.id)?.unwrap()))
        .unwrap();
    let trk_core::waits::WaitPayload::Gated { gate } = &accepted.payload else {
        panic!("expected gated wait")
    };
    assert_eq!(gate.context["completion_policy"], "pr_level");
    let discovery = f.ok(&["gates", "--issue", &f.id]);
    let selected = discovery["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| gate["reference"] == "gates.enterprise")
        .unwrap();
    assert_eq!(selected["completion_policy"], "strict_ancestry");
    assert_ne!(
        selected["definition_fingerprint"],
        gate.definition_fingerprint
    );
    assert_eq!(f.run()["result"], "failed");
    assert!(!f.dir.path().join("bin/requests.jsonl").exists());
    let shown = f.ok(&["show", &f.id]);
    assert_ne!(shown["state"], "closed");
    assert_eq!(
        shown["gate_result"]["evidence"]["error"]["code"],
        "handler_revoked"
    );
}

#[test]
fn surviving_verification_holds_the_common_checkout_until_reconciliation() {
    use std::time::{Duration, Instant};
    let f = Fixture::new(
        "local",
        r#"echo verify >> "$HOME/verified"; while [ ! -f "$HOME/release" ]; do sleep 0.02; done; exit 7"#,
    );
    let base = f.git(f.dir.path(), &["rev-parse", "HEAD"]);
    let other = f.ok(&[
        "create",
        "--repo",
        f.worktree.to_str().unwrap(),
        "Cleanup",
        "--type",
        "change",
        "--field",
        "scope=cleanup",
        "--field",
        "acceptance_criteria=remove",
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    f.ok(&["close", &other, "-m", "done"]);
    f.accept();
    let mut runner = f
        .command()
        .args(["queue", "run", &f.id, "--no-gc", "--json"])
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let start = Instant::now();
    while !f.home.path().join("verified").exists() {
        assert!(runner.try_wait().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::sleep(Duration::from_millis(10));
    }
    let held = f.ok(&["queue", "list"])["executions"][0].clone();
    assert_eq!(held["pid"], runner.id());
    assert_eq!(held["phase"], "running");
    assert!(held["birth"].is_string() && held["child_birth"].is_string());
    assert!(held["attempt_id"].is_string());
    let mut store = f.store();
    // Exercise resource contention independently of serialized pass admission.
    let error = store
        .write(ACTOR, false, |c| {
            c.reserve_execution(&other, trk_core::execution::Kind::Gc, None)
        })
        .unwrap_err();
    assert_eq!(error.code(), trk_core::Code::Busy);
    assert_eq!(error.to_json()["holder"]["generation"], held["generation"]);
    assert!(
        !f.command()
            .args(["wait", &f.id, "--reason", "overwrite"])
            .output()
            .unwrap()
            .status
            .success()
    );
    f.ok(&["note", &other, "unrelated writer"]);
    runner.kill().unwrap();
    runner.wait().unwrap();
    assert_eq!(f.ok(&["queue", "run", &f.id])["busy"], true);
    for args in [
        &["queue", "unlock"][..],
        &["gc", &other],
        &["reopen", &f.id],
    ] {
        assert!(
            !f.command().args(args).output().unwrap().status.success(),
            "{args:?}"
        );
    }
    std::fs::write(f.home.path().join("release"), "").unwrap();
    let start = Instant::now();
    loop {
        let result = f.ok(&["queue", "run", &f.id]);
        if result["busy"] == false {
            assert_eq!(result["results"][0]["result"], "failed", "{result}");
            break;
        }
        assert!(start.elapsed() < Duration::from_secs(8));
        std::thread::sleep(Duration::from_millis(30));
    }
    assert_eq!(f.git(f.dir.path(), &["rev-parse", "HEAD"]), base);
    assert_eq!(
        std::fs::read_to_string(f.home.path().join("verified")).unwrap(),
        "verify\n"
    );
    assert_eq!(f.ok(&["queue", "list"])["executions"], json!([]));
    f.ok(&["gc", &other]);
}
