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

#[path = "adoption/local.rs"]
mod local;
#[path = "adoption/preparation.rs"]
mod preparation;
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
if 'GateHeadChecks(' in r['query']:
    oid = json.loads((root / 'response').read_text())['data']['repository']['pullRequest']['headRefOid']
    assert r['variables'] == {'owner':'owner','name':'repo','oid':oid}
    print(json.dumps({'data':{'repository':{'nameWithOwner':'owner/repo','object':{'oid':oid}}}}))
    sys.exit()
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
        self.output(args, "json")
    }
    fn output(&self, args: &[&str], format: &str) -> Command {
        let mut c = Command::new(assert_cmd::cargo::cargo_bin("trk"));
        let root = self.dir.path();
        self.dir
            .bind(&mut c)
            .args(["--format", format])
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
    assert_eq!(binding["target"]["id"], "PR_42");
    assert_eq!(binding["target"]["reference"], URL);
    assert_eq!(binding["target"]["inputs"]["pr"], 42);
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

fn gone_session(composition: &str) -> Fixture {
    let f = Fixture::new(composition);
    let path = f.dir.path().join("tracker/config.toml");
    let mut config = fs::read_to_string(&path).unwrap();
    config.push_str(
        r#"
[launcher]
use = ["gone"]
send_delay = 0
[launcher.profiles.gone]
available = ["/usr/bin/true"]
start = ["/bin/sh", "-c", "echo {name}"]
exists = ["/usr/bin/false"]
send = ["/usr/bin/true"]
"#,
    );
    fs::write(path, config).unwrap();
    f
}

#[test]
fn unsupported_provider_policy_refuses_before_lookup_or_claim_release() {
    let f = Fixture::new("github");
    let path = f.dir.path().join("tracker/config.toml");
    let mut config = fs::read_to_string(&path).unwrap();
    config.push_str(
        r#"
[gates.invalid]
extends = "std.gates.pr-merged"
completion_policy = "strict_ancestry_typo"
[landings.invalid]
extends = "std.landings.github_pr"
gate = "gates.invalid"
[bindings.landing]
"std.workflows.repository_change" = "landings.invalid"
"#,
    );
    fs::write(path, config).unwrap();
    assert_eq!(f.refuse(&f.adopt())["reason"], "PR_POLICY");
    let run = f.ok(&["run", &f.id, "--print", "--full"]);
    let mut wait = vec![
        "wait", &f.id, "--gate", "invalid", "--reason", "observe", "--param", "pr=42",
    ];
    for dry in [false, true] {
        if dry {
            wait.push("--dry-run");
        }
        let refused = f.session(&run, &wait, false);
        assert_eq!(refused["reason"], "PR_POLICY", "{refused}");
        assert_eq!(f.show()["claim"]["run_id"], run["run_id"]);
    }
    assert!(!f.dir.path().join("reads").exists());
}

#[test]
fn adopted_launch_preserves_tracked_ignored_and_symlink_adapter_paths() {
    let f = Fixture::new("local");
    let binding = f.ok(&f.branch(BRANCH));
    let path = Path::new(binding["binding"]["worktree"].as_str().unwrap());
    fs::write(f.repo.join(".git/info/exclude"), "/private\n/link\n").unwrap();
    fs::write(path.join("private"), "operator data").unwrap();
    std::os::unix::fs::symlink("private", path.join("link")).unwrap();
    let config = f.dir.path().join("tracker/config.toml");
    let original = fs::read_to_string(&config).unwrap();
    for file in ["base", "private", "link", "generated"] {
        fs::write(&config, format!("{original}\n[harnesses.custom]\nextends = 'std.harnesses.omp'\nfiles = {{ '{file}' = 'adapter' }}\n")).unwrap();
        let run = ["run", &f.id, "--harness", "harnesses.custom", "--print"];
        if file == "generated" {
            f.ok(&run);
            assert_eq!(fs::read_to_string(path.join(file)).unwrap(), "adapter");
            break;
        }
        for mode in ["--dry-run", "--print"] {
            let refusal = f.refuse(&["run", &f.id, "--harness", "harnesses.custom", mode]);
            assert_eq!(refusal["path"], json!(path.join(file)), "{refusal}");
        }
        let issue = f.show();
        assert_eq!(issue["state"], "open");
        assert_eq!(issue["claims"], json!([]));
        assert_eq!(issue["runs"], json!([]));
    }
    assert_eq!(fs::read_to_string(path.join("base")).unwrap(), "initial");
    assert_eq!(
        fs::read_to_string(path.join("private")).unwrap(),
        "operator data"
    );
    assert_eq!(
        fs::read_link(path.join("link")).unwrap(),
        Path::new("private")
    );
}

// Advance the checkout just after Git reports the validated branch tip.
// No tracker revision, path or directory identity changes.
fn advance_after_validation(f: &Fixture, path: &str) {
    fs::write(f.dir.path().join("bin/advance"), path).unwrap();
    script(
        &f.dir.path().join("bin/git"),
        r#"#!/bin/sh
set -eu
marker=$(dirname "$0")/advance
case "$*" in
    *"for-each-ref "*" refs/heads/feature/existing")
        if [ -f "$marker" ]; then
            /usr/bin/git "$@"
            path=$(cat "$marker")
            rm "$marker"
            /usr/bin/git -C "$path" commit --allow-empty -q -m advanced
            exit 0
        fi ;;
esac
exec /usr/bin/git "$@"
"#,
    );
}

#[test]
fn manual_worker_and_replacement_reservations_refuse_late_adopted_commits() {
    for mode in ["manual", "worker", "replacement"] {
        let f = gone_session("local");
        let config = f.dir.path().join("tracker/config.toml");
        let original = fs::read_to_string(&config).unwrap();
        fs::write(
            config,
            format!("{original}\n[workers.test]\nquery = 'state=open'\nslots = 1\n"),
        )
        .unwrap();
        let binding = f.ok(&f.branch(BRANCH))["binding"].clone();
        let path = binding["worktree"].as_str().unwrap();
        let original = if mode == "replacement" {
            let launch = f.ok(&["run", &f.id, "--full"]);
            f.session(
                &launch["plan"],
                &[
                    "wait",
                    &f.id,
                    "--gate",
                    "timer",
                    "--param",
                    r#"after="1s""#,
                    "--reason",
                    "continue",
                ],
                true,
            );
            Some(launch["run_id"].clone())
        } else {
            None
        };
        advance_after_validation(&f, path);
        match mode {
            "manual" => {
                let error = f.refuse(&["run", &f.id, "--print"]);
                assert_eq!(error["target_head"], binding["observed_head"], "{error}");
            }
            "worker" => {
                let tick = f.ok(&["worker", "tick", "test"]);
                assert_eq!(tick["results"][0]["status"], "skipped", "{tick}");
                assert_eq!(tick["occupied_after"], 0);
            }
            _ => {
                response(
                    f.command(&["queue", "run", &f.id, "--no-gc"])
                        .env("TRK_NOW", "2090-01-01T00:00:00Z"),
                    true,
                );
            }
        }
        assert_eq!(
            f.git(&["-C", path, "rev-parse", "HEAD^"]),
            binding["observed_head"],
            "{mode}"
        );
        let issue = f.show();
        assert_eq!(issue["state"], "open", "{mode}");
        assert!(issue["claim"].is_null());
        if let Some(id) = original {
            // A failed continuation ends the waiting run and reopens the
            // issue, without reserving a replacement.
            assert_eq!(issue["runs"].as_array().unwrap().len(), 1);
            assert_eq!(issue["runs"][0]["id"], id);
            assert_eq!(issue["runs"][0]["outcome"], "reopened");
        } else {
            assert_eq!(issue["runs"], json!([]), "{mode}");
        }
    }
}

#[test]
fn prerequisite_replacement_keeps_dirty_unpushed_work_even_if_the_remote_advanced() {
    let f = gone_session("github");
    let binding = f.ok(&f.adopt())["binding"].clone();
    let launch = f.ok(&["run", &f.id, "--full"]);
    let path = binding["worktree"].as_str().unwrap();
    f.git(&["-C", path, "commit", "--allow-empty", "-m", "unpublished"]);
    let head = f.git(&["-C", path, "rev-parse", "HEAD"]);
    let file = Path::new(path).join("base");
    fs::write(&file, "staged").unwrap();
    f.git(&["-C", path, "add", "base"]);
    fs::write(&file, "unstaged").unwrap();
    f.session(
        &launch["plan"],
        &[
            "wait",
            &f.id,
            "--gate",
            "timer",
            "--param",
            r#"after="1s""#,
            "--reason",
            "continue",
        ],
        true,
    );
    let mut advanced = f.pr.clone();
    advanced["headRefOid"] = json!("c".repeat(40));
    f.snapshot(&advanced);
    let observed = response(
        f.command(&["queue", "run", &f.id, "--no-gc"])
            .env("TRK_NOW", "2090-01-01T00:00:00Z"),
        true,
    );
    assert_eq!(
        observed["results"][0]["result"], "pass_replaced",
        "{observed}"
    );
    let issue = f.show();
    assert_eq!(issue["claim"]["worktree"], path);
    assert_eq!(issue["work_binding"], binding);
    assert_ne!(issue["claim"]["run_id"], launch["run_id"]);
    assert_eq!(f.git(&["-C", path, "rev-parse", "HEAD"]), head);
    assert_eq!(f.git(&["-C", path, "show", ":base"]), "staged");
    assert_eq!(fs::read_to_string(file).unwrap(), "unstaged");
}

#[test]
fn delivered_target_allows_only_the_receipted_replacement_on_the_accepted_checkout() {
    let f = gone_session("github");
    let binding = f.ok(&f.adopt())["binding"].clone();
    let mut merged = f.pr.clone();
    merged["state"] = json!("MERGED");
    merged["merged"] = json!(true);
    merged["mergedAt"] = json!("2026-12-08T00:00:00Z");
    merged["mergeCommit"] = json!({"oid":"a".repeat(40)});
    merged["headRef"] = Value::Null;
    // The accepted policy permits an upstream rebase, not a local checkout switch.
    merged["headRefOid"] = json!("b".repeat(40));
    f.snapshot(&merged);
    f.refuse(&["run", &f.id, "--dry-run"]);
    f.snapshot(&f.pr);
    let launch = f.ok(&["run", &f.id, "--full"]);
    let run = &launch["plan"];
    f.session(
        run,
        &[
            "wait",
            &f.id,
            "--gate",
            "pr-merged",
            "--on-pass",
            "wake",
            "--reason",
            "continue",
        ],
        true,
    );
    f.snapshot(&merged);
    let observed = f.ok(&["queue", "run", &f.id, "--no-gc"]);
    assert_eq!(
        observed["results"][0]["result"], "pass_replaced",
        "{observed}"
    );
    let issue = f.show();
    assert_eq!(issue["state"], "claimed");
    assert_ne!(issue["claim"]["run_id"], run["run_id"]);
    assert_eq!(issue["claim"]["worktree"], binding["worktree"]);
    assert_eq!(issue["work_binding"], binding);
    assert_eq!(issue["launches"][1]["plan"]["work_binding"], binding);
}

#[test]
fn external_bundle_resolves_a_string_ticket_and_delivers_with_its_own_receipt() {
    let f = Fixture::new("local");
    f.git(&["remote", "remove", "origin"]);
    let root = f.dir.path().join("tracker");
    let path = root.join("config.toml");
    let mut config = fs::read_to_string(&path).unwrap();
    config.push_str(r#"
[bindings.landing]
"std.workflows.repository_change" = "landings.review"
[landings.review]
kind = "external_review"
description = "Review a tracked change"
gate = "gates.ship"
[gates.ship]
purpose = "completion"
description = "Observe ticket"
completion_policy = "ticket_status"
permissions = ["tickets:read"]
parameters.ticket = { type = "string", required = true, description = "Ticket key" }
parameters.since = { type = "instant", required = true, description = "Ticket creation time" }
parameters.tag = { type = "string", required = true, description = "Tag" }
display = { fields = [], link_hosts = [] }
receipt = { bindings = ["wait_id","revision","repository","base","head"], evidence = { shipped = "string" }, attestations = ["tickets:read"] }
[gates.ship.handler]
kind = "executable"
protocol = "gate-v1"
argv = ["./tickets"]
resolver = { args = ["inspect"], capability = "tickets:read" }
brokers."tickets:read".argv = ["./tickets", "observe"]
"#);
    fs::write(&path, &config).unwrap();
    let executable = root.join("tickets");
    let body = r"#!/usr/bin/env python3
import json, os, pathlib, subprocess, sys
p = pathlib.Path
r = json.load(sys.stdin)
provider = {'space':'tea', 'nested':[{'\x1b[31mzone\x1b[0m':'west\u202e\x1b]0;spoof\x07'}]}
if p('metadata-size').exists(): provider['data'] = 'x' * int(p('metadata-size').read_text())
if sys.argv[1:] == ['inspect']:
    assert not any(k.startswith('TRK_') for k in os.environ)
    assert r['protocol'] == 'resolve-v1' and r['reference'] == 'ticket:tea'
    assert r['completion_policy'] == 'ticket_status'
    updated = p('updated').exists()
    if p('response').exists():
        print(p('response').read_text())
        sys.exit()
    head = subprocess.check_output(['git', '-C', r['primary_worktree'], 'rev-parse', 'feature/existing'], text=True).strip()
    print(json.dumps(dict(protocol='resolve-v1', branch='feature/existing', base='main',
        source_repository='team/service', destination_repository='other' if p('drift').exists() else 'team/delivery',
        provider=provider, head_oid=head, target=dict(id='ref-7', reference='ticket:tea',
        label='Renamed' if updated else 'Ticket A', state='ready' if updated else 'reviewing',
        inputs={'ticket':'A', 'since':'2027-01-01T01:00:00+01:00', 'tag':'hot\u202e\x1b]0;spoof\x07'}))))
else:
    c, ex = r['context'], r['execution']
    assert c['target']['id'] == 'ref-7' and c['provider'] == provider
    assert (c['source_repository'], c['destination_repository']) == ('team/service', 'team/delivery')
    assert r['inputs'] == {'ticket':'A', 'since':'2027-01-01T00:00:00Z', 'tag':'hot\u202e\x1b]0;spoof\x07'} and c['completion_policy'] == 'ticket_status'
    if sys.argv[1:] == ['observe']:
        b = dict(wait_id=ex['wait_id'], revision=ex['revision'], repository=c['repository'], base=c['base'], head=c['head'])
        print(json.dumps(dict(bindings=b, evidence={'shipped':'A'})))
    else:
        proof = ex['capabilities']['tickets:read']
        receipt = dict(bindings=proof['bindings'], attestations=[proof['reference']], evidence={'shipped':dict(type='string',value='A')})
        print(json.dumps(dict(protocol='gate-v1',outcome='satisfied',summary='Shipped ticket A',facts={},receipt=receipt)))
";
    script(&executable, body);
    let adopt = ["adopt", &f.id, "--target", "ticket:tea"];
    let reply = root.join("response");
    fs::write(&reply, r#"{"protocol":"resolve-v1","protocol":"gate-v1"}"#).unwrap();
    assert!(
        f.refuse(&adopt)["message"]
            .as_str()
            .unwrap()
            .contains("resolve-v1")
    );
    assert!(f.show().get("work_binding").is_none());
    fs::remove_file(&reply).unwrap();
    // The response fits resolve-v1, but both the binding and the resolved
    // identity must fit together in a completion request.
    let before = f.git(&["worktree", "list", "--porcelain"]);
    fs::write(root.join("metadata-size"), "40960").unwrap();
    for preview in [true, false] {
        let mut command = f.command(&adopt);
        if preview {
            command.arg("--dry-run");
        }
        let error = response(&mut command, false);
        assert_eq!(error["reason"], "INCOMPATIBLE_POLICY", "{error}");
        assert!(error["message"].as_str().unwrap().contains("64 KiB"));
        assert!(f.show().get("work_binding").is_none());
        assert_eq!(f.git(&["worktree", "list", "--porcelain"]), before);
    }
    fs::write(root.join("metadata-size"), "16384").unwrap();
    let binding = f.ok(&adopt)["binding"].clone();
    assert_eq!(binding["source_repository"], "team/service");
    assert_eq!(binding["destination_repository"], "team/delivery");
    assert_eq!(
        binding["provider"]["nested"][0]["\x1b[31mzone\x1b[0m"],
        "west\u{202e}\x1b]0;spoof\x07"
    );
    let pretty = f.output(&["show", &f.id], "pretty").output().unwrap();
    assert!(pretty.status.success());
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(
        text.contains("zone: west")
            && text.contains("tag: hot")
            && !text.contains("spoof")
            && !text.contains('\u{202e}'),
        "{text}"
    );
    assert_eq!(
        binding["target"]["inputs"],
        json!({"ticket":"A","since":"2027-01-01T00:00:00Z","tag":"hot\u{202e}\x1b]0;spoof\x07"})
    );
    fs::write(root.join("updated"), "").unwrap();
    assert_eq!(f.ok(&adopt)["action"], "unchanged");
    assert_eq!(f.show()["work_binding"], binding);
    script(&executable, &format!("{body}\n# new policy\n"));
    f.refuse(&["run", &f.id, "--dry-run"]);
    script(&executable, body);
    let run = f.ok(&["run", &f.id, "--print", "--full"]);
    assert_eq!(run["landing_kind"], "external_review");
    fs::write(&reply, "offline").unwrap();
    let gates = f.session(&run, &["gates", "--issue", &f.id], true);
    let selected = gates["gates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|gate| gate["name"] == "ship")
        .unwrap();
    assert_eq!(selected["parameters"]["ticket"]["default"], "A");
    let wait = ["wait", &f.id, "--gate", "ship", "--reason", "observe"];
    f.session(&run, &wait, false);
    fs::remove_file(reply).unwrap();
    fs::write(root.join("drift"), "").unwrap();
    assert_eq!(
        f.session(&run, &wait, false)["reason"],
        "TARGET_IDENTITY_MISMATCH"
    );
    fs::remove_file(root.join("drift")).unwrap();
    let mut wrong = wait.to_vec();
    wrong.extend(["--param", r#"ticket="B""#]);
    let rejected = f.session(&run, &wrong, false);
    assert_eq!(rejected["reason"], "TARGET_IDENTITY_MISMATCH", "{rejected}");
    assert_eq!(f.show()["state"], "claimed");
    let accepted = f.session(&run, &wait, true);
    assert_eq!(accepted["waiting"]["inputs"]["ticket"], "A");
    assert_eq!(accepted["waiting"]["inputs"], binding["target"]["inputs"]);
    let target = &accepted["waiting"]["context"]["target"];
    assert_eq!(target["inputs"], binding["target"]["inputs"]);
    assert_eq!(target["id"], "ref-7");
    assert_eq!(target["label"], "Renamed");
    assert_eq!(target["state"], "ready");
    let observed = f.ok(&["queue", "run", &f.id, "--no-gc"]);
    assert_eq!(observed["results"][0]["result"], "passed", "{observed}");
    assert_eq!(f.show()["state"], "closed");
    assert!(!f.dir.path().join("reads").exists());
}

#[test]
fn branch_uses_selected_checkout_and_preserves_revisions() {
    let f = Fixture::new("local");
    let args = f.branch(BRANCH);
    let preview = response(f.command(&args).arg("--dry-run"), true);
    assert_eq!(preview["binding"]["branch"], BRANCH);
    assert!(preview["binding"]["target"].is_null());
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
