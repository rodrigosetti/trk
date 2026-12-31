#![allow(
    clippy::panic,
    clippy::unwrap_used,
    reason = "Integration fixture setup and assertions fail the test on unexpected input or I/O"
)]

use std::fmt::Write as _;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

mod support;

#[path = "support/process.rs"]
mod fixture_process;

#[path = "repositories/server.rs"]
mod server;

struct Fixture {
    root: PathBuf,
    dir: support::FixtureDir,
}

impl Fixture {
    fn new() -> Self {
        Self::installed(&["install"])
    }

    fn installed(args: &[&str]) -> Self {
        let dir = support::FixtureDir::new(tempfile::tempdir().unwrap());
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("home")).unwrap();
        let fixture = Self { root, dir };
        fixture.trk(&fixture.root, args);
        fixture
    }

    fn command(&self, exe: &str, cwd: &Path) -> Command {
        let mut command = Command::new(exe);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap())
            .env("HOME", self.root.join("home"))
            .env("TMPDIR", &self.root)
            .env("TRK_HOME", self.root.join("tracker"))
            .env("TRK_ACTOR", "human:fixture@example.com")
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .current_dir(cwd);
        self.dir.bind(&mut command);
        command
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
        let mut command = self.command(env!("CARGO_BIN_EXE_trk"), cwd);
        command.arg("--json");
        command
    }

    fn trk(&self, cwd: &Path, args: &[&str]) -> Value {
        data(&self.cli(cwd).args(args).output().unwrap())
    }

    fn fail(&self, args: &[&str], code: &str) -> Value {
        let out = self.cli(&self.root).args(args).output().unwrap();
        assert!(!out.status.success(), "{args:?}: {out:?}");
        let value = envelope(&out);
        assert_eq!(value["error"]["code"], code, "{args:?}: {value}");
        value["error"].clone()
    }

    fn create(&self, cwd: &Path, selector: &str, title: &str, extra: &[&str]) -> Value {
        let mut command = self.cli(cwd);
        change(&mut command, selector, title);
        data(&command.args(extra).output().unwrap())
    }

    fn inventory(&self) -> Value {
        self.trk(&self.root, &["repo", "list"])
    }
}

fn envelope(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"))
}

fn data(output: &Output) -> Value {
    let value = envelope(output);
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

fn assert_id_format(id: &str, prefix: Option<&str>) {
    let suffix = if let Some(prefix) = prefix {
        let Some((actual, suffix)) = id.split_once('-') else {
            panic!("expected a prefixed issue ID, got {id}");
        };
        assert_eq!(actual, prefix);
        suffix
    } else {
        id
    };
    assert!(
        suffix.len() >= 5
            && suffix
                .bytes()
                .all(|c| b"0123456789abcdefghjkmnpqrstvwxyz".contains(&c)),
        "invalid random suffix in {id}"
    );
}

#[test]
fn new_ids_use_only_the_selected_primary_slug_or_its_override() {
    let e = Fixture::new();
    let user = e.root.join("tracker/config.toml");
    let config = fs::read_to_string(&user).unwrap();
    fs::write(&user, format!("{config}\n[issues]\nprefix = 'global'\n")).unwrap();
    for (name, prefix) in [
        ("trk", "trk"),
        ("my-awesome-app", "maa"),
        ("BackendService", "bs"),
        ("._HTTPServer_v2", "hsv"),
        ("2026", "2026"),
        ("abcdefghijklmnop", "abcdefghijkl"),
        ("a-b-c-d-e-f-g-h-i-j-k-l-m", "abcdefghijkl"),
        ("工具", "repo"),
    ] {
        let repo = e.init(name, "main");
        let subdir = repo.join("otherName");
        fs::create_dir(&subdir).unwrap();
        let issue = e.create(&subdir, ".", name, &[]);
        assert_eq!(issue["repository"]["primary_root"], json!(repo));
        assert_id_format(issue["id"].as_str().unwrap(), Some(prefix));
    }
    let repo = e.root.join("my-awesome-app");
    let linked = e.root.join("UnrelatedWorktree");
    e.git(
        &repo,
        &["worktree", "add", "-q", "--detach", "../UnrelatedWorktree"],
    );
    for root in [&repo, &linked] {
        fs::create_dir(root.join(".trk")).unwrap();
    }
    fs::write(
        linked.join(".trk/config.toml"),
        "schema = 2\n[issues]\nprefix = 'wrong'\n",
    )
    .unwrap();
    let from_link = e.create(&linked, ".", "Linked checkout", &[]);
    let id = from_link["id"].as_str().unwrap();
    assert_id_format(id, Some("maa"));

    let manifest = repo.join(".trk/config.toml");
    for invalid in [
        "''",
        "'UP'",
        "'a-b'",
        "'a_b'",
        "' api '",
        "'é'",
        "'abcdefghijklm'",
        "3",
    ] {
        fs::write(
            &manifest,
            format!("schema = 2\n[issues]\nprefix = {invalid}\n"),
        )
        .unwrap();
        let error = e.fail(
            &["create", "Invalid", "--repo", "UnrelatedWorktree"],
            "config_invalid",
        );
        assert!(error["message"].as_str().unwrap().contains("prefix"));
    }
    fs::write(&manifest, "schema = 2\n[issues]\nprefix = 'api'\n").unwrap();
    let from_override = e.create(&linked, ".", "Override", &["--blocked-by", id]);
    let new_id = from_override["id"].as_str().unwrap();
    assert_id_format(new_id, Some("api"));
    assert_eq!(from_override["deps"]["blocked_by"][0]["id"], id);
    assert_eq!(e.trk(&linked, &["show", id])["id"], id);
    let standalone = research(&e, &linked, &["--id", "00001"]);
    assert_eq!(standalone, "00001");
    assert_id_format(&research(&e, &linked, &[]), None);
    e.trk(&linked, &["dep", "add", new_id, "--blocks", &standalone]);
    assert_eq!(
        e.trk(&e.root, &["show", &standalone])["deps"]["blocked_by"][0]["id"],
        new_id
    );
}

#[test]
fn compact_whoami_matches_full_identity_with_and_without_a_checkout() {
    let e = Fixture::new();
    let repo = e.init("repo", "main");
    let compare = |cwd: &Path, selection: &[&str]| {
        let full = e.cli(cwd).arg("whoami").args(selection).output().unwrap();
        let compact = e
            .cli(cwd)
            .args(["whoami", "--compact"])
            .args(selection)
            .output()
            .unwrap();
        let diagnostic = data(&full);
        let identity = data(&compact);
        assert_eq!(
            envelope(&full)["schema_version"],
            envelope(&compact)["schema_version"]
        );
        assert!(diagnostic["context"]["settings"].is_object());
        assert!(diagnostic["queue"].is_object());
        assert_eq!(
            identity,
            json!({
                "version": diagnostic["version"],
                "actor": diagnostic["actor"],
                "home": diagnostic["home"],
                "repository": diagnostic["repository"],
                "db": diagnostic["db"],
                "skill": diagnostic["skill"],
            })
        );
        identity
    };

    let global = compare(&e.root, &[]);
    assert_eq!(global, compare(&repo, &[]));
    assert_eq!(global["home"], json!(e.root.join("tracker")));
    assert_eq!(global["db"], json!(e.root.join("tracker/trk.db")));
    assert_eq!(global["actor"], "human:fixture@example.com");
    assert_eq!(global["skill"], "current");
    assert_eq!(global["repository"], Value::Null);

    let selected = compare(&e.root, &["--repo", "repo"]);
    assert_eq!(selected["repository"]["primary_root"], json!(repo));
    assert_eq!(selected["repository"]["id"], Value::Null);
    assert_eq!(e.inventory(), json!([]));

    let issue = e.create(&repo, ".", "Record checkout", &[]);
    let selected = compare(&repo, &["--repo", "."]);
    assert_eq!(selected["repository"], issue["repository"]);
    assert_eq!(compare(&repo, &[]), global);
}

#[test]
fn selected_primary_overlays_only_its_own_catalog_and_never_probes() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let home = e.root.join("tracker");
    let user = home.join("config.toml");
    let marker = e.root.join("executed");
    fs::write(
        &user,
        format!(
            r#"
schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[run]
base = "user-base"
verify = "touch {}"
worktrees = "ours"
[launcher]
use = ["trap"]
[launcher.profiles.trap]
available = ["sh", "-c", "touch {}"]
start = ["sh", "-c", "touch {}"]
"#,
            marker.display(),
            marker.display(),
            marker.display()
        ),
    )
    .unwrap();
    let inherited = e.trk(&api, &["fields", "--repo", ".", "--verbose"]);
    assert_eq!(inherited["context"]["manifests"], json!([{"File":user}]));
    assert_eq!(inherited["type"], "change");
    assert!(!api.join(".trk").exists());
    e.git(&api, &["worktree", "add", "-q", "--detach", "../linked"]);
    let linked = e.root.join("linked");
    for root in [&api, &web, &linked] {
        fs::create_dir(root.join(".trk")).unwrap();
    }
    fs::write(linked.join(".trk/config.toml"), "invalid = [").unwrap();
    let overlay = api.join(".trk/config.toml");
    fs::write(
        &overlay,
        format!(
            r#"schema = 2
[run]
base = "api-base"
verify = ""
[launcher]
use = ["api"]
[launcher.profiles.api]
available = ["sh", "-c", "touch {marker}"]
start = ["sh", "-c", "touch {marker}"]
"#,
            marker = marker.display()
        ),
    )
    .unwrap();
    fs::write(
        web.join(".trk/config.toml"),
        r#"
schema = 2
use = "std.compositions.github"
[imports]
std = "builtin:standard@1"
[issues]
default_type = "feature"
"#,
    )
    .unwrap();
    let fields = e.trk(&linked, &["fields", "--repo", ".", "--verbose"]);
    let context = &fields["context"];
    assert_eq!(context["repository_root"], json!(api));
    assert_eq!(
        context["manifests"],
        json!([{"File":user},{"File":overlay}])
    );
    assert_eq!(context["composition"]["value"]["identity"]["name"], "local");
    assert_eq!(
        context["settings"]["run.verify"][2]["Source"]["bundle"]["File"],
        json!(overlay)
    );
    assert_eq!(
        context["selected"]["landing"]["identity"]["name"],
        "local_merge"
    );
    let who = e.trk(&api, &["whoami", "--repo", "../web"]);
    assert_eq!(who["default_type"], "feature");
    assert_eq!(who["worktrees"], json!(home.join("ours")));
    assert_eq!(who["db"], json!(home.join("trk.db")));
    assert_eq!(
        who["context"]["composition"]["origins"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        who["context"]["selected"]["landing"]["identity"]["name"],
        "github_pr"
    );
    let check = e.trk(&web, &["agent", "check", "--repo", "../linked"]);
    assert_eq!(&check["context"], context);
    assert!(
        check["plans"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["base"] == "api-base")
    );
    assert_eq!(e.inventory(), json!([]));
    let a = e.create(&linked, ".", "API", &[]);
    let b = e.create(&api, "../web", "Web", &[]);
    for (issue, cwd, root, base, landing) in [
        (&a, &web, &api, "api-base", "local_merge"),
        (&b, &api, &web, "user-base", "github_pr"),
    ] {
        let id = issue["id"].as_str().unwrap();
        let plan = e.trk(cwd, &["run", id, "--dry-run", "--full"]);
        let receipt = e.trk(cwd, &["run", id, "--dry-run"]);
        assert_eq!(receipt["repository"], plan["issue"]["repository"]);
        assert_eq!(receipt["manifests"], plan["provenance"]["manifests"]);
        let preview = e.trk(
            cwd,
            &["agent", "preview", "std.agents.implementer", "--issue", id],
        );
        for p in [&plan, &preview] {
            assert_eq!(p["issue"]["repository"], issue["repository"]);
            assert_eq!(p["base"], base);
            assert_eq!(p["landing_kind"], landing);
            assert_eq!(
                p["launchers"][0]["name"],
                if root == &api { "api" } else { "trap" }
            );
            assert_eq!(
                p["provenance"]["manifests"][1]["File"],
                json!(root.join(".trk/config.toml"))
            );
            assert_eq!(p["launchers"][0]["availability"], "unresolved");
        }
        let gates = e.trk(cwd, &["gates", "--issue", id]);
        assert_eq!(gates["landing"], plan["gates"]["landing"]);
        assert!(e.trk(cwd, &["show", id])["claim"].is_null());
    }
    assert!(!marker.exists());
    assert!(!home.join("ours").exists());
}

#[test]
fn replacement_uses_declaring_imports_and_inherited_prompt_anchors() {
    let e = Fixture::new();
    let repo = e.init("custom", "main");
    let kit = repo.join(".trk/kit");
    fs::create_dir_all(&kit).unwrap();
    fs::write(
        repo.join(".trk/config.toml"),
        r#"
schema = 2
use = "kit.compositions.team"
[imports]
kit = "kit/bundle.toml"
"#,
    )
    .unwrap();
    fs::write(
        kit.join("bundle.toml"),
        r#"
schema = 2
[imports]
std = "builtin:standard@1"
local = "role.toml"
[exports.compositions]
team = "compositions.team"
[compositions.base]
types = { incident = "types.incident" }
routes = { incident = { agent = "local.agents.reader", workflow = "std.workflows.notes" } }
compute = { default = "std.compute.normal" }
[compositions.team]
extends = "compositions.base"
default_type = "incident"
[types.incident]
extends = "std.types.bug"
fields = ["evidence"]
"#,
    )
    .unwrap();
    fs::write(
        kit.join("role.toml"),
        r#"
schema = 2
[imports]
std = "builtin:standard@1"
[exports.agents]
reader = "agents.reader"
[agents.reader]
extends = "std.agents.researcher"
instructions = ["prompts.rules"]
[prompts.rules]
source = "file"
path = "rules.j2"
"#,
    )
    .unwrap();
    fs::write(kit.join("rules.j2"), "Owner {% include 'detail.j2' %}").unwrap();
    fs::write(kit.join("detail.j2"), "LOCAL DETAIL").unwrap();
    fs::write(repo.join(".trk/detail.j2"), "WRONG").unwrap();
    let fields = e.trk(&repo, &["fields", "--repo", ".", "--verbose"]);
    assert_eq!(fields["type"], "incident");
    assert_eq!(fields["fields"], json!(["evidence"]));
    assert_eq!(
        fields["origin"]["origins"][1]["bundle"]["File"],
        json!(kit.join("bundle.toml"))
    );
    let inactive = e.fail(
        &["fields", "--repo", "custom", "--type", "change"],
        "invalid_field",
    );
    assert_eq!(inactive["allowed"], json!(["incident"]));
    let issue = e.trk(
        &repo,
        &[
            "create",
            "--repo",
            ".",
            "Inspect",
            "--field",
            "evidence=first",
        ],
    );
    let id = issue["id"].as_str().unwrap();
    let edited = e.trk(&e.root, &["edit", id, "--field", "evidence=second"]);
    assert_eq!(edited["content"]["answers"]["evidence"], "second");
    let plan = e.trk(&e.root, &["run", id, "--dry-run", "--full"]);
    assert_eq!(
        plan["agent"]["reference"]["identity"]["bundle"]["File"],
        json!(kit.join("role.toml"))
    );
    assert!(
        plan["instructions"]
            .as_str()
            .unwrap()
            .contains("Owner LOCAL DETAIL")
    );
    assert!(plan["landing"].is_null());
    assert_eq!(e.trk(&repo, &["fields"])["type"], "research");
}

#[test]
fn invalid_and_installation_only_overlays_fail_locally_without_fallback() {
    let e = Fixture::new();
    let bad = e.init("broken", "main");
    let good = e.init("good", "main");
    let issue = e.create(&bad, ".", "Before breakage", &[]);
    let id = issue["id"].as_str().unwrap();
    fs::create_dir(bad.join(".trk")).unwrap();
    let path = bad.join(".trk/config.toml");
    for body in [
        "unknown = true",
        "[run]\nworktrees = '/tmp/redirect'",
        "[queue]\nstart_if_gone = true",
        "[capacity]\nslots = 99",
        "[user]\nemail = 'other@example.org'",
        "[skill]\nlinks = []",
        "[claims]\nagent_lease = '1s'",
        "[wait]\nchat_resume = true",
        "use = 'std.compositions.local'",
        "[imports]\nkit = 'missing.toml'",
        "broken = [",
    ] {
        fs::write(&path, format!("schema = 2\n{body}")).unwrap();
        let error = e.fail(&["fields", "--repo", "broken"], "config_invalid");
        assert!(
            error["message"]
                .as_str()
                .unwrap()
                .contains(path.to_str().unwrap()),
            "{error}"
        );
    }
    e.fail(&["create", "--repo", "broken", "Invalid"], "config_invalid");
    e.fail(&["run", id, "--dry-run"], "config_invalid");
    e.fail(&["agent", "check", "--repo", "broken"], "config_invalid");
    e.fail(
        &["agent", "preview", "std.agents.implementer", "--issue", id],
        "config_invalid",
    );
    e.fail(
        &[
            "agent",
            "preview",
            "std.agents.implementer",
            "--issue",
            id,
            "--repo",
            "good",
        ],
        "bad_args",
    );
    assert_eq!(e.trk(&bad, &["show", id])["title"], "Before breakage");
    assert_eq!(e.trk(&bad, &["list"])[0]["id"], id);
    assert_eq!(e.trk(&bad, &["ready", "--repo", "."])[0]["id"], id);
    assert_eq!(e.trk(&good, &["fields", "--repo", "."])["type"], "change");
    let global = e.trk(&bad, &["whoami"]);
    assert!(global["context"]["repository_root"].is_null());
    assert_eq!(global["default_type"], "research");
    let personal = e.trk(
        &bad,
        &[
            "create",
            "Unassociated",
            "--field",
            "question=Why?",
            "--field",
            "scope=Local",
        ],
    );
    let preview = e.trk(
        &bad,
        &[
            "run",
            personal["id"].as_str().unwrap(),
            "--dry-run",
            "--full",
        ],
    );
    assert!(preview["issue"]["repository"].is_null());
    assert!(preview["base"].is_null());
    assert_eq!(
        preview["workspace"]["cwd"],
        preview["identity"]["session_dir"]
    );
    assert_eq!(e.inventory(), json!([issue["repository"]]));
    fs::remove_file(&path).unwrap();
    symlink("absent", &path).unwrap();
    e.fail(&["fields", "--repo", "broken"], "config_invalid");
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
fn filing_in_an_agent_checkout_needs_an_independent_selector() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    e.trk(&api, &["epic", "create", "delivery"]);
    let parent = e.create(&api, ".", "Parent", &["--epic", "delivery"]);
    let parent = parent["id"].as_str().unwrap();
    let run = trk_core::Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap()
    .write("agent:omp:fixture", false, |c| {
        let claim = c.claim(
            parent,
            trk_core::ops::ClaimOpts {
                agent: Some("implementer".into()),
                ..Default::default()
            },
        )?;
        let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
        c.run_phase(&run.id, "launching")?;
        c.run_phase(&run.id, "started")?;
        Ok(run)
    })
    .unwrap();
    let followup = || {
        let mut cmd = e.cli(&api);
        cmd.env("TRK_ACTOR", "agent:omp:fixture")
            .env("TRK_RUN_ID", run.id.as_str())
            .env(
                "TRK_AUTHORITY_GENERATION",
                run.authority_generation.to_string(),
            )
            .env("TRK_ISSUE", parent)
            .env("TRK_REPO", &api)
            .args([
                "create",
                "Follow-up",
                "--blocked-by",
                parent,
                "--epic",
                "delivery",
            ]);
        cmd
    };
    let out = followup()
        .args(["--type", "change", "--run"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        envelope(&out)["error"]["message"]
            .as_str()
            .unwrap()
            .contains("--repo . or --repo PATH")
    );
    assert_eq!(ids(&e.trk(&api, &["list"])), [parent]);
    let answers = ["--field", "question=Why?", "--field", "scope=Review"];
    let standalone = data(&followup().args(answers).output().unwrap());
    assert_eq!(standalone["type"], "research");
    assert!(standalone["repository"].is_null());
    assert_eq!(standalone["deps"]["blocked_by"][0]["id"], parent);
    assert_eq!(standalone["created_by"], "agent:omp:fixture");
    let other = data(
        &followup()
            .args(["--repo", "../web", "--type", "research"])
            .args(answers)
            .output()
            .unwrap(),
    );
    assert_eq!(other["repository"]["primary_root"], json!(web));
    for args in [
        vec!["create", "Invalid", "--no-repo"],
        vec!["create", "Invalid", "--clear-repo"],
        vec!["edit", parent, "--no-repo"],
        vec!["edit", parent, "--repo", ".", "--clear-repo"],
    ] {
        let out = e.cli(&api).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
    }
}

#[test]
fn moves_validate_the_target_contract_and_commit_one_attributed_edit() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    fs::create_dir(web.join(".trk")).unwrap();
    let manifest = web.join(".trk/config.toml");
    fs::write(
        &manifest,
        r#"
schema = 2
[imports]
std = "builtin:standard@1"
[types.web]
extends = "std.types.change"
fields = ["url"]
[routes.change]
type = "types.web"
agent = "std.agents.implementer"
workflow = "std.workflows.repository_change"
"#,
    )
    .unwrap();
    let first = e.create(&web, "../api", "Original", &[]);
    let id = first["id"].as_str().unwrap();
    e.trk(&api, &["note", id, "Keep this evidence"]);
    let before = e.trk(&api, &["log", id]);
    let fields = e.trk(&api, &["fields", "--repo", "../web", "--verbose"]);
    assert_eq!(fields["fields"], json!(["url"]));
    for args in [
        vec!["--clear-repo"],
        vec!["--repo", "web"],
        vec!["--repo", "web", "--field", "scope=wrong contract"],
        vec!["--repo", "web", "--field", "url=valid", "--epic", "absent"],
        vec![
            "--clear-repo",
            "--type",
            "research",
            "--field",
            "scope=incomplete",
        ],
    ] {
        let mut edit = vec!["edit", id, "--title", "Must roll back"];
        edit.extend(args);
        e.fail(&edit, "invalid_field");
    }
    let mut edit = vec![
        "edit",
        id,
        "--repo",
        "../web",
        "--field",
        "url=first",
        "-t",
        "Moved",
    ];
    edit.push("--dry-run");
    assert_eq!(e.trk(&api, &edit)["repository"]["primary_root"], json!(web));
    assert_eq!(e.trk(&api, &["log", id]), before);
    assert_eq!(e.trk(&api, &["show", id])["title"], "Original");
    assert_eq!(e.inventory(), json!([first["repository"]]));
    edit.pop();
    let moved = e.trk(&api, &edit);
    assert_eq!(moved["id"], id);
    assert_eq!(moved["title"], "Moved");
    assert_eq!(moved["repository"]["primary_root"], json!(web));
    assert_eq!(moved["content"]["answers"], json!({"url": "first"}));
    let history = e.trk(&api, &["log", id]);
    let events = history.as_array().unwrap();
    assert_eq!(&events[..events.len() - 1], before.as_array().unwrap());
    let event = events.last().unwrap();
    assert_eq!(event["actor"], "human:fixture@example.com");
    assert_eq!(
        event["payload"]["changes"]["repository_id"],
        json!({
            "from": first["repository"]["id"], "to": moved["repository"]["id"], "origin": fields["origin"],
        })
    );
    let updated = e.trk(&api, &["edit", id, "--field", "url=second"]);
    assert_eq!(updated["repository"], moved["repository"]);
    fs::write(
        &manifest,
        "schema = 2\nuse = 'compositions.empty'\n[compositions.empty]\n",
    )
    .unwrap();
    let historical = e.trk(&api, &["edit", id, "--title", "Retained"]);
    assert_eq!(historical["content"], updated["content"]);
    assert_eq!(
        e.trk(&api, &["show", id, "--verbose"])["content"],
        updated["content"]
    );
    let detached = e.trk(
        &web,
        &[
            "edit",
            id,
            "--clear-repo",
            "--type",
            "research",
            "--field",
            "question=Why?",
            "--field",
            "scope=Design",
        ],
    );
    assert_eq!(detached["id"], id);
    assert_eq!(detached["type"], "research");
    assert!(detached["repository"].is_null());
    assert_eq!(detached["content"]["answers"]["question"], "Why?");
    let reattached = e.trk(&api, &["edit", id, "--repo", "."]);
    assert_eq!(reattached["repository"], first["repository"]);
    assert_eq!(reattached["content"], detached["content"]);
}

#[test]
fn ownership_waiting_and_closed_state_prevent_moves_without_registering_the_target() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let id = research(&e, &api, &[]);
    for transition in [
        vec!["claim", &id],
        vec!["wait", &id, "--reason", "Review pending"],
        vec!["close", &id, "-m", "Review complete"],
    ] {
        e.trk(&api, &transition);
        let before = e.trk(&api, &["log", &id]);
        e.fail(
            &["edit", &id, "--repo", "api", "-t", "Invalid"],
            "invalid_state",
        );
        assert_eq!(e.trk(&api, &["log", &id]), before);
        assert_eq!(e.inventory(), json!([]));
    }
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
    let a = data(&a.wait_with_output().unwrap());
    let b = data(&b.wait_with_output().unwrap());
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
    assert_id_format(id, Some("original"));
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
    assert_eq!(after["id"], id);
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
    assert_id_format(filed_again["id"].as_str().unwrap(), Some("moved"));
    assert_eq!(
        e.trk(
            &other,
            &["run", filed_again["id"].as_str().unwrap(), "--dry-run"]
        )["base"],
        "selected-base"
    );
}

fn research(e: &Fixture, cwd: &Path, extra: &[&str]) -> String {
    let mut command = e.cli(cwd);
    command.args([
        "create",
        "Compare storage",
        "--field",
        "question=Which database?",
        "--field",
        "scope=Local",
    ]);
    data(&command.args(extra).output().unwrap())["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn upgrade_reviews_the_saved_checkout_and_independent_work_from_any_directory() {
    let e = Fixture::new();
    let api = e.init("api", "api-main");
    let web = e.init("web", "web-main");
    let change = e.create(&api, ".", "Review me", &[]);
    let independent = research(&e, &web, &[]);
    for root in [&api, &web] {
        fs::create_dir(root.join(".trk")).unwrap();
    }
    let overlay = api.join(".trk/config.toml");
    fs::write(&overlay, "schema = 2\n[run]\nbase = 'stable'\n").unwrap();
    fs::write(web.join(".trk/config.toml"), "invalid = [").unwrap();
    let review = |cwd: &Path| e.trk(cwd, &["upgrade"])["semantic_migration"].take();
    let report = review(&web);
    assert_eq!(report, review(&e.root));
    assert_eq!(report["default_type"]["new"], "change");
    assert_eq!(report["default_type_without_repository"]["new"], "research");
    let plan = |report: &Value, name: &str| {
        report["types"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["type"] == name)
            .unwrap()["new"]
            .clone()
    };
    let saved = plan(&report, "change");
    assert_eq!(
        saved["plan"]["issue"]["repository"]["primary_root"],
        json!(api)
    );
    assert_eq!(saved["plan"]["issue"]["id"], change["id"]);
    assert_eq!(saved["plan"]["base"], "stable");
    let scratch = plan(&report, "research");
    assert_eq!(scratch["plan"]["issue"]["id"], independent);
    assert!(scratch["plan"]["issue"]["repository"].is_null());
    assert!(scratch["plan"]["workspace"]["worktree"].is_null());
    fs::write(overlay, "invalid = [").unwrap();
    let broken = review(&web);
    assert_eq!(plan(&broken, "change")["status"], "unavailable");
    assert_eq!(plan(&broken, "research"), scratch);
}

fn managed_fixture(e: &Fixture, script: &str) {
    fs::write(
        e.root.join("tracker/config.toml"),
        format!(
            r#"
schema = 2
use = "std.compositions.local"
[imports]
std = "builtin:standard@1"
[compute]
default = "compute.local"
[compute.profiles.local]
harness = "harnesses.local"
[harnesses.local]
command = "/bin/sh"
args = ["-ec", '''{script}''']
tool_policy = {{ unrestricted = [] }}
briefing = "arg"
[launcher]
use = ["shell"]
send_delay = 0
[launcher.profiles.shell]
start = ["sh", "-c", "exec sh -c \"$1\"", "fixture", "{{shell_command}}"]
send = ["false"]
exists = ["true"]
"#
        ),
    )
    .unwrap();
}

fn worker_catalog(e: &Fixture, repos: &[&Path], capacity: usize) {
    managed_fixture(e, "exit 0");
    let home = e.root.join("tracker/config.toml");
    let mut config = fs::read_to_string(&home).unwrap();
    writeln!(
        config,
        "\n[capacity]\nslots = {capacity}\n[workers.default]\nquery = 'state=open'\nslots = 3"
    )
    .unwrap();
    fs::write(home, config).unwrap();
    for repo in repos {
        fs::create_dir(repo.join(".trk")).unwrap();
        fs::write(
            repo.join(".trk/config.toml"),
            r#"schema = 2
[views.pending]
query = "state=open"
limit = 1
[workers.default]
query = "@pending"
slots = 1
[launcher.profiles.shell]
start = ["sh", "-c", "pwd >> launches; echo same-terminal"]
exists = ["sh", "-c", "touch probed"]
send = ["sh", "-c", 'echo "$1" >> deliveries', "send", "{text}"]
"#,
        )
        .unwrap();
    }
}

#[test]
fn worker_scopes_keep_selection_capacity_and_control_routes_separate() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let other = e.init("other", "main");
    worker_catalog(&e, &[&api, &web], 2);
    let preview = |repo: &str| {
        e.trk(
            &e.root,
            &["worker", "tick", "default", "--repo", repo, "--dry-run"],
        )
    };
    assert_eq!(preview("api")["decision"], "no_match");
    assert_eq!(e.inventory(), json!([]));
    e.fail(
        &["worker", "tick", "default", "--repo", "other", "--dry-run"],
        "not_found",
    );
    let unassociated = research(&e, &other, &["-p", "P0"]);
    let a = e.create(&api, ".", "Api", &[]);
    let b = e.create(&web, ".", "Web", &[]);
    let a_id = a["id"].as_str().unwrap();
    let b_id = b["id"].as_str().unwrap();
    e.git(&api, &["worktree", "add", "-q", "--detach", "../linked"]);
    assert_eq!(preview("linked")["results"][0]["issue"], a_id);
    let status = e.trk(&api, &["worker", "status", "default", "--repo", "../web"]);
    assert_eq!(status["selection"]["issues"], json!([b_id]));
    assert_eq!(status["enabled"], false);
    assert_eq!(status["queue"]["enabled"], false);
    assert!(status["supervisor"].is_null());
    let global = || e.trk(&web, &["worker", "tick", "default", "--dry-run"]);
    assert_eq!(global()["results"][0]["issue"], unassociated);
    assert!(!api.join("launches").exists());
    let tick = |repo: &str| e.trk(&e.root, &["worker", "tick", "default", "--repo", repo]);
    let first = tick("api");
    let second = tick("web");
    for (issue, result, root) in [(&a, &first, &api), (&b, &second, &web)] {
        let key = format!(
            "repo:{}:default",
            issue["repository"]["id"].as_str().unwrap()
        );
        assert_eq!(result["worker"], key);
        assert_eq!(result["attempts"][0]["worker"], key);
        assert_eq!(result["results"][0]["issue"], issue["id"]);
        assert_eq!(result["results"][0]["status"], "started");
        assert_eq!(
            fs::read_to_string(root.join("launches")).unwrap().trim(),
            root.to_str().unwrap()
        );
        let row = e.trk(&other, &["worker", "status", &key]);
        assert_eq!(row["occupied"], 1);
        assert_eq!(row["enabled"], false);
    }
    fs::remove_file(api.join("probed")).unwrap();
    assert_eq!(preview("api")["decision"], "full");
    assert!(!api.join("probed").exists());
    assert_eq!(global()["decision"], "full");
    assert_eq!(global()["occupied"], 0);
    e.trk(&web, &["send", a_id, "API only"]);
    assert!(
        fs::read_to_string(api.join("deliveries"))
            .unwrap()
            .contains("API only")
    );
    assert!(!web.join("deliveries").exists());
    let actor = first["attempts"][0]["actor"].as_str().unwrap();
    data(
        &e.cli(&other)
            .env("TRK_ACTOR", actor)
            .args(["wait", a_id, "--reason", "decision"])
            .output()
            .unwrap(),
    );
    assert_eq!(preview("api")["attempts"][0]["state"], "waiting");
    assert_eq!(preview("api")["occupied"], 0);
    assert_eq!(global()["available"], 1);
    let restored = e.trk(&web, &["resume", a_id, "--message", "continue"]);
    assert_eq!(restored["actor"], actor);
    let after = preview("api");
    assert_eq!(
        after["attempts"][0]["run_id"],
        first["attempts"][0]["run_id"]
    );
    assert_eq!(after["occupied"], 1);
    let overlay = api.join(".trk/config.toml");
    fs::write(
        &overlay,
        fs::read_to_string(&overlay)
            .unwrap()
            .replace(">> deliveries", ">> redirected"),
    )
    .unwrap();
    e.fail(&["send", a_id, "must not redirect"], "config_invalid");
    assert!(!api.join("redirected").exists());
    e.trk(&api, &["send", b_id, "WEB only"]);
    assert!(
        fs::read_to_string(web.join("deliveries"))
            .unwrap()
            .contains("WEB only")
    );
    assert_eq!(
        e.trk(&other, &["worker", "list"])["workers"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn worker_resume_waits_for_its_original_checkout_without_global_fallback() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    worker_catalog(&e, &[&api], 1);
    let issue = e.create(&api, ".", "Decision", &[]);
    let id = issue["id"].as_str().unwrap();
    let tick = e.trk(&e.root, &["worker", "tick", "default", "--repo", "api"]);
    let attempt = &tick["attempts"][0];
    data(
        &e.cli(&e.root)
            .env("TRK_ACTOR", attempt["actor"].as_str().unwrap())
            .args(["wait", id, "--reason", "Choose"])
            .output()
            .unwrap(),
    );
    let moved = e.root.join("moved");
    fs::rename(&api, &moved).unwrap();
    let request = e.trk(&e.root, &["resume", id, "--message", "Proceed"]);
    assert_eq!(request["outcome"], "queued");
    assert!(e.trk(&e.root, &["show", id])["claim"].is_null());
    assert_eq!(
        e.trk(&e.root, &["worker", "tick", "default", "--dry-run"])["available"],
        1
    );
    e.trk(&e.root, &["server", "stop"]);
    let store = trk_core::Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let pending = store.read(None, |c| c.resumption(id)).unwrap().unwrap();
    assert_eq!(pending.worker, attempt["worker"]);
    assert!(!moved.join("deliveries").exists());
    fs::rename(moved, &api).unwrap();
    e.trk(
        &e.root,
        &[
            "worker",
            "admit",
            &pending.worker,
            "--resumption",
            &pending.seq.to_string(),
        ],
    );
    let restored = e.trk(&e.root, &["show", id]);
    assert_eq!(restored["claim"]["run_id"], attempt["run_id"]);
    assert_eq!(restored["claim"]["authority_generation"], 2);
    assert!(
        fs::read_to_string(api.join("deliveries"))
            .unwrap()
            .contains("Proceed")
    );
}

#[test]
fn worker_admission_uses_saved_scope_and_isolates_missing_checkout_backoff() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    worker_catalog(&e, &[&api, &web], 3);
    let a = e.create(&api, ".", "Api", &[]);
    let b = e.create(&web, ".", "Web", &[]);
    let key = |issue: &Value| {
        format!(
            "repo:{}:default",
            issue["repository"]["id"].as_str().unwrap()
        )
    };
    let (broken, healthy) = (key(&a), key(&b));
    let mut store = trk_core::Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    store
        .write("human:fixture@example.com", false, |c| {
            c.set_worker_enabled(&broken, true)?;
            c.set_worker_enabled(&healthy, true)?;
            Ok(())
        })
        .unwrap();
    drop(store);
    fs::rename(&api, e.root.join("moved")).unwrap();
    e.fail(&["worker", "admit", &broken], "invalid_state");
    let list = e.trk(&web, &["worker", "list"]);
    let row = list["workers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["worker"] == broken)
        .unwrap();
    assert_eq!(row["selection"]["decision"], "unavailable");
    assert!(row["last_failure"]["next_retry_at"].is_string());
    assert_eq!(list["queue"]["enabled"], false);
    assert_eq!(e.trk(&web, &["worker", "admit", &broken])["skipped"], true);
    let result = e.trk(&e.root, &["worker", "admit", &healthy]);
    e.trk(&e.root, &["worker", "stop", "--all"]);
    assert_eq!(result["results"][0]["issue"], b["id"]);
    assert_eq!(result["attempts"][0]["worker"], healthy);
    assert_eq!(
        e.trk(&web, &["worker", "status", "default"])["enabled"],
        false
    );
    assert_eq!(
        e.trk(&web, &["show", a["id"].as_str().unwrap()])["state"],
        "open"
    );
}

#[test]
fn worker_global_and_local_selection_cannot_both_own_an_issue() {
    let e = Fixture::new();
    let repo = e.init("api", "main");
    worker_catalog(&e, &[&repo], 2);
    let issue = e.create(&repo, ".", "Contested", &[]);
    let id = issue["id"].as_str().unwrap();
    let launch = |extra: &[&str]| {
        e.cli(&e.root)
            .args(["worker", "tick", "default"])
            .args(extra)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let global = launch(&[]);
    let local = launch(&["--repo", "api"]);
    let results = [global, local].map(|child| data(&child.wait_with_output().unwrap()));
    assert_eq!(
        results
            .iter()
            .filter(|tick| tick["decision"] == "dispatched")
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(repo.join("launches"))
            .unwrap()
            .lines()
            .count(),
        1
    );
    let runs = e.trk(&repo, &["runs", id]);
    assert_eq!(runs.as_array().unwrap().len(), 1);
    assert_eq!(
        runs[0]["worker"],
        results
            .iter()
            .find(|r| r["decision"] == "dispatched")
            .unwrap()["worker"]
    );
}

#[test]
fn managed_api_launch_from_web_uses_linked_primary_and_pins_landing() {
    let e = Fixture::new();
    let api = e.init("api", "stable");
    let web = e.init("web", "main");
    e.git(&api, &["worktree", "add", "-q", "--detach", "../linked"]);
    let linked = e.root.join("linked");
    for root in [&api, &web, &linked] {
        fs::create_dir(root.join(".trk")).unwrap();
    }
    let config = api.join(".trk/config.toml");
    fs::write(
        &config,
        "schema = 2\n[run]\nbase = 'stable'\nverify = 'make api-test'\n",
    )
    .unwrap();
    fs::write(web.join(".trk/config.toml"), "schema = 2\nuse = 'std.compositions.github'\n[imports]\nstd = 'builtin:standard@1'\n[run]\nbase = 'main'\nverify = 'make web-test'\n").unwrap();
    fs::write(linked.join(".trk/config.toml"), "broken = [").unwrap();
    managed_fixture(
        &e,
        r#"
git branch --show-current > "$HOME/branch"
pwd > "$HOME/workspace"
cd "$HOME"
trk --json whoami > who
trk --json show "$TRK_ISSUE" --with runs,claims > active
trk --json create Followup --field question=Why --field scope=Local > followup
trk --json wait "$TRK_ISSUE" --gate local-merged --reason Land > accepted
"#,
    );
    let issue = e.create(&linked, ".", "API change", &[]);
    let id = issue["id"].as_str().unwrap();
    assert_id_format(id, Some("api"));
    let preview = e.trk(
        &linked,
        &["agent", "preview", "std.agents.implementer", "--issue", id],
    );
    let dry = e.trk(&web, &["run", id, "--dry-run", "--full"]);
    let target = e
        .root
        .join("tracker/worktrees")
        .join(issue["repository"]["id"].as_str().unwrap())
        .join(id);
    assert!(!target.exists());
    let actual = data(
        &e.cli(&web)
            .env("TRK_HOME", "../tracker")
            .env("GIT_DIR", web.join(".git"))
            .env("GIT_WORK_TREE", &web)
            .args(["run", id, "--foreground", "--full"])
            .output()
            .unwrap(),
    );
    assert_eq!(actual["exit_code"], 0);
    for plan in [&preview, &dry, &actual["plan"]] {
        assert_eq!(plan["workspace"]["cwd"], json!(target));
        assert_eq!(plan["issue"]["repository"], issue["repository"]);
        assert_eq!(plan["base"], "stable");
        assert_eq!(plan["landing_kind"], "local_merge");
    }
    let home = e.root.join("home");
    let read = |name: &str| {
        let result: Value = serde_json::from_slice(&fs::read(home.join(name)).unwrap()).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        result["data"].clone()
    };
    assert_eq!(
        fs::read_to_string(home.join("workspace")).unwrap().trim(),
        target.to_str().unwrap()
    );
    assert_eq!(
        fs::read_to_string(home.join("branch")).unwrap().trim(),
        format!("trk/{id}")
    );
    assert_eq!(read("who")["home"], json!(e.root.join("tracker")));
    assert_eq!(read("who")["actor"], actual["actor"]);
    assert_eq!(read("active")["claim"]["run_id"], actual["run_id"]);
    assert_eq!(read("active")["claim"]["authority_generation"], 1);
    let followup = read("followup");
    assert!(followup["repository"].is_null());
    assert_id_format(followup["id"].as_str().unwrap(), None);
    assert_eq!(followup["created_by"], actual["actor"]);
    let context = &read("accepted")["waiting"]["context"];
    assert_eq!(context["primary_worktree"], json!(api));
    assert_eq!(context["worktree"], json!(target));
    assert_eq!(context["verify"], "make api-test");
    assert_eq!(context["base"], "stable");
    let history = e.trk(&web, &["runs", id]);
    assert_eq!(history[0]["checkout"]["primary_root"], json!(api));
    assert_eq!(history[0]["workspace"]["cwd"], json!(target));
    assert_eq!(history[0]["branch"], format!("trk/{id}"));
}

#[test]
fn managed_research_uses_private_run_scratch_for_notes_and_timer() {
    let e = Fixture::new();
    let web = e.init("web", "main");
    fs::create_dir(web.join(".trk")).unwrap();
    fs::write(web.join(".trk/config.toml"), "invalid = [").unwrap();
    managed_fixture(
        &e,
        r#"
test "$PWD" = "$TRK_HOME/sessions/$TRK_RUN_ID"
test ! -e visited
touch visited
cd "$HOME"
trk --json note "$TRK_ISSUE" "observed $TRK_RUN_ID" >&2
trk --json wait "$TRK_ISSUE" --gate timer --param 'after="1m"' --reason Later >&2
"#,
    );
    let mut previous = None;
    for _ in 0..2 {
        let id = research(&e, &web, &[]);
        let dry = e.trk(&web, &["run", &id, "--dry-run", "--full"]);
        assert!(!Path::new(dry["workspace"]["cwd"].as_str().unwrap()).exists());
        let result = e.trk(&web, &["run", &id, "--full"]);
        for plan in [&dry, &result["plan"]] {
            assert!(plan["base"].is_null());
            assert!(plan["issue"]["repository"].is_null());
            assert!(plan["workspace"]["worktree"].is_null());
            assert!(plan["identity"]["branch"].is_null());
            assert_eq!(plan["workspace"]["cwd"], plan["identity"]["session_dir"]);
            assert!(
                plan["briefing"]
                    .as_str()
                    .unwrap()
                    .contains("isolated session scratch")
            );
        }
        let run = result["run_id"].as_str().unwrap();
        let scratch = e.root.join("tracker/sessions").join(run);
        assert!(scratch.join("visited").is_file());
        assert_ne!(previous.as_ref(), Some(&scratch));
        previous = Some(scratch);
        let shown = e.trk(&web, &["show", &id, "--with", "notes,runs"]);
        assert_eq!(shown["state"], "waiting", "{shown}");
        assert!(
            shown["notes"]
                .to_string()
                .contains(&format!("observed {run}"))
        );
        assert!(shown["runs"][0]["branch"].is_null());
        let context = &shown["waiting"]["context"];
        assert_eq!(context["workspace"], result["plan"]["workspace"]["cwd"]);
        assert_eq!(context["run_id"], run);
        for key in ["base", "branch", "worktree", "repository"] {
            assert!(context[key].is_null(), "{context}");
        }
    }
}

#[test]
fn managed_configuration_selects_only_the_requested_manifest() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    for associated in [false, true] {
        let mut args = vec![
            "create",
            "Update settings",
            "--type",
            "trk_config",
            "--field",
            "requested_change=Change base",
            "--field",
            "validation_criteria=Preview",
        ];
        if associated {
            args.extend(["--repo", "."]);
        }
        let issue = e.trk(&api, &args);
        let id = issue["id"].as_str().unwrap();
        let target = if associated {
            api.join(".trk/config.toml")
        } else {
            e.root.join("tracker/config.toml")
        };
        for mode in ["--dry-run", "--print"] {
            let plan = e.trk(&e.root, &["run", id, mode, "--full"]);
            assert_eq!(plan["workspace"]["configuration"], json!(target));
            assert_eq!(
                plan["workspace"]["cwd"],
                if associated {
                    json!(api)
                } else {
                    plan["identity"]["session_dir"].clone()
                }
            );
            assert!(
                plan["briefing"]
                    .as_str()
                    .unwrap()
                    .contains(target.to_str().unwrap())
            );
            assert!(plan["workspace"]["worktree"].is_null());
        }
    }
    assert!(!api.join(".trk").exists());
}

#[test]
fn invalid_launch_context_never_probes_or_reserves() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let issue = e.create(&api, ".", "API change", &[]);
    let id = issue["id"].as_str().unwrap();
    fs::create_dir(api.join(".trk")).unwrap();
    fs::write(api.join(".trk/config.toml"), "bad = [").unwrap();
    for code in ["config_invalid", "invalid_state"] {
        for args in [
            vec!["run", id, "--dry-run"],
            vec!["run", id],
            vec!["agent", "preview", "std.agents.implementer", "--issue", id],
        ] {
            let out = e.cli(&web).args(args).output().unwrap();
            assert!(!out.status.success());
            assert_eq!(envelope(&out)["error"]["code"], code);
        }
        let shown = e.trk(&web, &["show", id, "--with", "runs,claims"]);
        assert_eq!(shown["claims"], json!([]));
        assert_eq!(shown["runs"], json!([]));
        assert!(!e.root.join("tracker/worktrees").exists());
        assert!(!e.root.join("tracker/sessions").exists());
        if code == "config_invalid" {
            fs::rename(&api, e.root.join("moved")).unwrap();
        }
    }
}

#[test]
fn managed_repository_profile_cannot_be_replaced_by_the_user_route() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    managed_fixture(&e, "exit 0");
    fs::create_dir(api.join(".trk")).unwrap();
    let overlay = api.join(".trk/config.toml");
    fs::write(
        &overlay,
        r#"schema = 2
[launcher.profiles.shell]
start = ["echo", "api-terminal"]
send = ["sh", "-c", 'echo "$1" > "$HOME/sent"', "fixture", "{name}"]
exists = ["true"]
"#,
    )
    .unwrap();
    let issue = e.create(&api, ".", "Pinned", &[]);
    let id = issue["id"].as_str().unwrap();
    let run = e.trk(&web, &["run", id]);
    assert_eq!(run["terminal"], "api-terminal");
    e.trk(&e.root, &["send", id, "Still on API"]);
    assert_eq!(
        fs::read_to_string(e.root.join("home/sent")).unwrap(),
        "api-terminal\n"
    );
    fs::remove_file(overlay).unwrap();
    e.fail(&["send", id, "No fallback"], "config_invalid");
    let history = e.trk(&web, &["runs", id]);
    assert!(history[0]["terminal_presence"].is_null());
    assert_eq!(history[0]["claim_authority"], "claimed");
    assert_eq!(history[0]["id"], run["run_id"]);
}

fn ids(rows: &Value) -> Vec<&str> {
    rows.as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect()
}

#[test]
fn dashboard_filters_retain_external_edges_and_refresh_from_other_directories() {
    let e = Fixture::new();
    let left = e.init("left/api", "main");
    let right = e.init("right/api", "main");
    let path = left.to_str().unwrap();
    let personal = research(&e, &left, &[]);
    let blocker = e.create(&right, ".", "External blocker", &[]);
    let blocker_id = blocker["id"].as_str().unwrap();
    let filtered = || e.trk(&right, &["dashboard", "--repo", path]);
    let empty = filtered();
    assert_eq!(empty["issues"], json!([]));
    assert_eq!(empty["repository_filter"], path);
    assert_eq!(e.inventory().as_array().unwrap().len(), 1);
    let dependent = e.create(
        &right,
        path,
        "Dependent",
        &["--blocked-by", blocker_id, "--blocked-by", &personal],
    );
    let all = e.trk(&left, &["dashboard"]);
    assert_eq!(all["repository_filter"], Value::Null);
    assert_eq!(all["repositories"], e.inventory());
    assert_eq!(all["issues"].as_array().unwrap().len(), 3);
    let before = filtered();
    assert_eq!(ids(&before["issues"]), [dependent["id"].as_str().unwrap()]);
    assert_eq!(before["counts"]["blocked"], 1);
    assert_eq!(before["counts"]["ready"], 0);
    assert!(
        before["activity"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["issue_id"] == dependent["id"])
    );
    let edges = before["issues"][0]["blocked_by"].as_array().unwrap();
    assert!(
        edges
            .iter()
            .any(|edge| edge["id"] == personal && edge["repository"].is_null())
    );
    assert!(
        edges
            .iter()
            .any(|edge| edge["id"] == blocker_id && edge["repository"] == blocker["repository"])
    );
    let poll = e
        .cli(&right)
        .args([
            "dashboard",
            "--repo",
            path,
            "--wait-change",
            before["etag"].as_str().unwrap(),
            "--timeout",
            "4s",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    e.trk(
        &left,
        &["edit", blocker_id, "--title", "Renamed outside filter"],
    );
    let changed = data(&poll.wait_with_output().unwrap());
    assert_ne!(changed["etag"], before["etag"]);
    assert_eq!(changed["activity"], before["activity"]);
    assert!(
        changed["issues"][0]["blocked_by"]
            .as_array()
            .unwrap()
            .iter()
            .any(|edge| edge["title"] == "Renamed outside filter")
    );
    assert_eq!(changed["etag"], filtered()["etag"]);
    e.trk(&left, &["close", blocker_id, "-m", "done"]);
    assert_eq!(filtered()["counts"]["blocked"], 1);
    e.trk(&right, &["close", &personal, "-m", "done"]);
    let ready = filtered();
    assert_eq!(ready["counts"]["ready"], 1);
    assert_eq!(ready["counts"]["closed"], 0);
    assert_eq!(ready["repositories"], all["repositories"]);
}

#[test]
fn installation_views_search_priority_and_archived_epics_share_member_filters() {
    let e = Fixture::new();
    let api = e.init("first/api", "main");
    let web = e.init("second/api", "main");
    let config = e.root.join("tracker/config.toml");
    let mut settings = fs::read_to_string(&config).unwrap();
    settings.push_str(
        r#"
[views.found]
query = 'text~"storage" epic=delivery'
limit = 1
[views.personal]
query = "repo=none"
"#,
    );
    fs::write(config, settings).unwrap();
    e.trk(&api, &["epic", "create", "delivery"]);
    let a = e.create(
        &api,
        ".",
        "Storage engine",
        &["--epic", "delivery", "-p", "P2"],
    );
    let b = e.create(&web, ".", "Client", &["--epic", "delivery", "-p", "P0"]);
    let a = a["id"].as_str().unwrap();
    let b = b["id"].as_str().unwrap();
    let p = research(&e, &web, &["--epic", "delivery", "-p", "P1"]);
    e.trk(&api, &["note", b, "Storage details"]);
    e.trk(&api, &["note", a, "Storage details"]);
    fs::create_dir(api.join(".trk")).unwrap();
    fs::write(api.join(".trk/config.toml"), "invalid = [").unwrap();
    for cmd in ["list", "ready"] {
        assert_eq!(
            ids(&e.trk(&api, &[cmd, "text~storage"])),
            [b, p.as_str(), a]
        );
        assert_eq!(ids(&e.trk(&api, &[cmd, "@found"])), [b]);
        assert_eq!(ids(&e.trk(&api, &[cmd, "@found", "--repo", "."])), [a]);
        assert_eq!(ids(&e.trk(&api, &[cmd, "@found repo=none"])), [p.as_str()]);
        assert_eq!(ids(&e.trk(&api, &[cmd, "repo!=none"])), [b, a]);
        assert_eq!(e.trk(&api, &[cmd, "--repo", ".", "@personal"]), json!([]));
    }
    for invalid in ["repo=api", "repo~none", "repo in (none,api)"] {
        e.fail(&["list", invalid], "bad_query");
    }
    let table = e
        .command(env!("CARGO_BIN_EXE_trk"), &api)
        .args(["--format", "pretty", "list"])
        .output()
        .unwrap();
    assert!(table.status.success());
    let table = String::from_utf8(table.stdout).unwrap();
    for root in [&api, &web] {
        assert!(table.contains(root.to_str().unwrap()), "{table}");
    }
    assert_eq!(e.trk(&api, &["epic", "list"])[0]["issue_count"], 3);
    assert_eq!(
        e.trk(&api, &["epic", "list", "@found"])[0]["issue_count"],
        1
    );
    e.trk(&api, &["close", b]);
    e.trk(&web, &["epic", "archive", "delivery"]);
    assert_eq!(e.trk(&api, &["epic", "list"]), json!([]));
    assert_eq!(e.trk(&api, &["epic", "list", "--all"])[0]["issue_count"], 3);
    assert_eq!(
        e.trk(&web, &["epic", "list", "--all", "--repo", "."])[0]["issue_count"],
        1
    );
    assert_eq!(
        e.trk(&api, &["epic", "list", "--all", "repo=none"])[0]["issue_count"],
        1
    );
    assert_eq!(
        ids(&e.trk(&api, &["list", "epic=delivery"])),
        [b, p.as_str(), a]
    );
    assert_eq!(ids(&e.trk(&api, &["ready", "@found"])), [p.as_str()]);
    let other = research(&e, &api, &[]);
    e.fail(&["edit", &other, "--epic", "delivery"], "invalid_field");
}

#[test]
fn cross_context_blockers_drive_claim_run_and_dispatch_even_without_a_checkout() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let config = e.root.join("tracker/config.toml");
    let mut settings = fs::read_to_string(&config).unwrap();
    settings.push_str(
        "\n[views.web]\nquery = 'title~Client'\n[workers.clients]\nquery = '@web'\nslots = 2\n",
    );
    fs::write(config, settings).unwrap();
    let p = research(&e, &api, &[]);
    let a = e.create(&api, ".", "API", &[]);
    let a = a["id"].as_str().unwrap();
    let all = e.create(
        &web,
        ".",
        "Client all",
        &["--blocked-by", a, "--blocked-by", &p],
    );
    let any = e.create(
        &api,
        "../web",
        "Client any",
        &["--blocked-by", a, "--blocker-mode", "any"],
    );
    let all = all["id"].as_str().unwrap();
    let any = any["id"].as_str().unwrap();
    e.trk(&web, &["dep", "add", any, "--blocked-by", &p]);
    e.trk(&api, &["dep", "add", all, "--blocks", any]);
    e.fail(&["dep", "add", any, "--blocks", a], "cycle");
    e.fail(&["dep", "add", any, "--blocks", &p], "cycle");
    e.trk(&web, &["dep", "remove", all, "--blocks", any]);
    e.fail(
        &["dep", "add", &format!("api:{a}"), "--blocks", all],
        "not_found",
    );
    let claim = e.trk(&web, &["claim", a]);
    assert!(claim["claim"]["worktree"].is_null());
    e.trk(&web, &["wait", a, "--reason", "Review"]);
    let blocked = e.trk(&web, &["list", "--repo", ".", "blocked", "--sort", "title"]);
    assert_eq!(ids(&blocked), [all, any]);
    let mut blockers = [a, p.as_str()];
    blockers.sort_unstable();
    assert_eq!(blocked[0]["derived"]["blocked_by"], json!(blockers));
    assert_eq!(ids(&blocked[0]["deps"]["blocked_by"]), blockers);
    let pretty = e
        .command(env!("CARGO_BIN_EXE_trk"), &web)
        .args(["--format", "pretty", "list", "--repo", "."])
        .output()
        .unwrap();
    assert!(pretty.status.success());
    let text = String::from_utf8(pretty.stdout).unwrap();
    assert!(
        text.contains(&format!("by {}", blockers.join(", "))),
        "{text}"
    );
    let dispatch = || e.trk(&web, &["worker", "tick", "clients", "--dry-run"]);
    let assert_blocked = |id: &str| {
        for args in [vec!["claim", id], vec!["run", id, "--dry-run"]] {
            assert_eq!(e.fail(&args, "blocked")["blocked_by"], json!(blockers));
        }
    };
    assert_blocked(any);
    assert_eq!(dispatch()["results"], json!([]));
    e.fail(&["run", "--query", "@web", "--dry-run"], "not_found");
    e.trk(&web, &["reopen", a]);
    e.trk(&web, &["close", a, "--abandoned"]);
    assert_blocked(all);
    assert_blocked(any);
    e.trk(&web, &["close", &p]);
    assert_eq!(ids(&e.trk(&web, &["ready", "--repo", "."])), [any]);
    assert_eq!(
        dispatch()["results"],
        json!([{"issue": any, "status": "preview"}])
    );
    assert_eq!(
        e.trk(&web, &["run", "--query", "@web", "--dry-run", "--full"])["issue"]["id"],
        any
    );
    e.trk(&web, &["claim", any]);
    e.trk(&web, &["release", any]);
    e.trk(&web, &["reopen", &p]);
    assert_blocked(any);
    e.trk(&web, &["reopen", a]);
    fs::rename(&api, e.root.join("moved")).unwrap();
    assert_blocked(all);
    assert_eq!(dispatch()["results"], json!([]));
    e.fail(&["run", a, "--dry-run"], "invalid_state");
    assert_eq!(e.trk(&web, &["show", a])["state"], "open");
    e.trk(&web, &["dep", "remove", any, "--blocked-by", a]);
    e.trk(&web, &["close", &p]);
    assert_eq!(e.fail(&["claim", all], "blocked")["blocked_by"], json!([a]));
    e.trk(&web, &["dep", "add", a, "--blocks", any]);
    e.trk(&web, &["close", a]);
    assert_eq!(
        ids(&e.trk(&web, &["ready", "--repo", ".", "--sort", "title"])),
        [all, any]
    );
    e.trk(&web, &["reopen", a]);
    assert_eq!(ids(&e.trk(&web, &["ready", "--repo", "."])), [any]);
}

#[test]
fn filtered_reads_preserve_ownership_and_writes_sweep_stored_deadlines_globally() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let a = e.create(&api, ".", "API", &[]);
    let a = a["id"].as_str().unwrap();
    let p = research(&e, &web, &[]);
    fs::create_dir(web.join(".trk")).unwrap();
    fs::write(web.join(".trk/config.toml"), "[claims]\nagent_lease = '1s'").unwrap();
    let at = |now: &str, args: &[&str]| {
        data(&e.cli(&web).env("TRK_NOW", now).args(args).output().unwrap())
    };
    let start = "2026-11-20T10:00:00Z";
    let later = "2026-11-20T10:05:00Z";
    at(start, &["claim", a, "--lease", "2m"]);
    let personal = at(start, &["claim", &p, "--as", "agent:omp:personal"]);
    assert!(personal["claim"]["worktree"].is_null());
    assert_eq!(personal["claim"]["lease_until"], "2026-11-20T10:30:00Z");
    assert_eq!(
        ids(&at(later, &["list", "stale-lease", "--repo", "../api"])),
        [a]
    );
    assert_eq!(at(later, &["show", a])["state"], "claimed");
    at(later, &["note", &p, "Trigger a sweep"]);
    assert_eq!(at(later, &["show", a])["state"], "open");
    assert_eq!(at(later, &["show", &p])["claim"], personal["claim"]);
}

fn closed_run(e: &Fixture, id: &str) -> Value {
    let plan = e.trk(&e.root, &["run", id, "--print", "--full"]);
    e.trk(&e.root, &["close", id, "--force"]);
    plan
}

#[test]
fn gc_from_another_clone_uses_the_materialized_linked_checkout_after_defaults_change() {
    let e = Fixture::new();
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    e.git(
        &api,
        &["worktree", "add", "-q", "-b", "linked", "../linked"],
    );
    let issue = e.create(&e.root, "linked", "Collect by identity", &[]);
    let id = issue["id"].as_str().unwrap();
    let plan = closed_run(&e, id);
    let path = Path::new(plan["workspace"]["worktree"].as_str().unwrap());
    let branch = format!("trk/{id}");
    let decoy = e.root.join("tracker/new-default").join(id);
    e.git(
        &web,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            decoy.to_str().unwrap(),
        ],
    );
    let manifest = e.root.join("tracker/config.toml");
    let mut settings: toml::Table =
        toml::from_str(&fs::read_to_string(&manifest).unwrap()).unwrap();
    settings
        .entry("run")
        .or_insert_with(|| toml::Table::new().into())
        .as_table_mut()
        .unwrap()
        .insert("worktrees".into(), "new-default".into());
    fs::write(manifest, toml::to_string(&settings).unwrap()).unwrap();
    let preview = e.trk(&web, &["gc", id, "--dry-run"]);
    let target = &preview["issues"][0]["worktree"]["items"][0];
    assert_eq!(target["path"], json!(path));
    assert_eq!(target["run_id"], plan["identity"]["run_id"]);
    assert_eq!(target["repository_id"], issue["repository"]["id"]);
    assert!(path.is_dir());
    let result = e.trk(&web, &["gc", id]);
    assert_eq!(
        result["issues"][0]["branch"]["status"], "removed",
        "{result}"
    );
    assert!(!path.exists());
    assert!(decoy.join(".git").is_file());
    assert!(e.root.join("linked/.git").is_file());
    e.git(
        &web,
        &["show-ref", "--verify", &format!("refs/heads/{branch}")],
    );
}

#[test]
fn gc_never_follows_a_missing_replaced_or_explicitly_moved_checkout() {
    let e = Fixture::new();
    let api = e.init("original", "main");
    let issue = e.create(&api, ".", "Keep these resources", &[]);
    let id = issue["id"].as_str().unwrap();
    let plan = closed_run(&e, id);
    let path = Path::new(plan["workspace"]["worktree"].as_str().unwrap());
    let scratch = Path::new(plan["identity"]["session_dir"].as_str().unwrap());
    let moved = e.root.join("moved");
    fs::rename(&api, &moved).unwrap();
    for state in ["missing", "replacement", "moved"] {
        if state == "replacement" {
            e.init("original", "main");
        } else if state == "moved" {
            fs::rename(&api, e.root.join("replacement")).unwrap();
            e.trk(&e.root, &["repo", "move", "original", "moved"]);
        }
        for args in [&["gc", id, "--dry-run"][..], &["gc", id][..]] {
            let result = e.trk(&e.root, args);
            for key in ["worktree", "branch", "session_dir"] {
                assert_eq!(
                    result["issues"][0][key]["status"], "skipped",
                    "{state}: {result}"
                );
            }
            assert!(path.join(".git").is_file() && scratch.is_dir());
        }
    }
}

#[test]
fn gc_rejects_recreated_worktrees_even_with_the_same_branch_and_path() {
    let e = Fixture::new();
    let repo = e.init("repo", "main");
    let issue = e.create(&repo, ".", "Reused path", &[]);
    let id = issue["id"].as_str().unwrap();
    let plan = closed_run(&e, id);
    let path = plan["workspace"]["worktree"].as_str().unwrap();
    e.git(&repo, &["worktree", "remove", path]);
    e.git(&repo, &["worktree", "add", path, &format!("trk/{id}")]);
    for args in [&["gc", id, "--dry-run"][..], &["gc", id][..]] {
        let result = e.trk(&e.root, args);
        assert_eq!(
            result["issues"][0]["worktree"]["status"], "skipped",
            "{result}"
        );
        assert_eq!(result["issues"][0]["branch"]["status"], "skipped");
        assert!(Path::new(path).join(".git").exists());
    }
}

#[test]
fn gc_unassociated_scratch_keeps_config_archives_and_reused_directories() {
    let e = Fixture::new();
    let home = e.root.join("tracker");
    let config = fs::read(home.join("config.toml")).unwrap();
    let id = research(&e, &e.root, &[]);
    let plan = closed_run(&e, &id);
    let scratch = Path::new(plan["identity"]["session_dir"].as_str().unwrap());
    let archive = home.join("backups").join(scratch.file_name().unwrap());
    fs::create_dir_all(&archive).unwrap();
    fs::write(archive.join("history"), "archive").unwrap();
    let preview = e.trk(&e.root, &["gc", &id, "--dry-run"]);
    assert_eq!(preview["issues"][0]["session_dir"]["status"], "removed");
    assert!(scratch.is_dir());
    let result = e.trk(&e.root, &["gc", &id]);
    let issue = &result["issues"][0];
    assert_eq!(issue["session_dir"]["items"][0]["path"], json!(scratch));
    assert!(issue["session_dir"]["items"][0]["repository_id"].is_null());
    assert_eq!(issue["worktree"]["status"], "absent");
    assert_eq!(issue["branch"]["status"], "absent");
    assert!(!scratch.exists());
    fs::create_dir(scratch).unwrap();
    fs::write(scratch.join("new-owner"), "keep").unwrap();
    let retry = e.trk(&e.root, &["gc", &id]);
    assert_eq!(retry["issues"][0]["session_dir"]["status"], "skipped");
    assert!(scratch.join("new-owner").is_file());
    assert_eq!(fs::read(home.join("config.toml")).unwrap(), config);
    assert_eq!(
        fs::read_to_string(archive.join("history")).unwrap(),
        "archive"
    );
}

#[test]
fn queue_lands_each_accepted_checkout_with_its_own_base_verification_and_receipt() {
    let e = Fixture::new();
    managed_fixture(
        &e,
        r#"
printf '%s' "$TRK_ISSUE" > delivered
git add delivered
git -c user.name=Fixture -c user.email=fixture@example.com commit -qm change
trk --json wait "$TRK_ISSUE" --gate local-merged --reason Land >&2
"#,
    );
    let mut waits = Vec::new();
    for (name, base) in [("api", "stable"), ("web", "main")] {
        let repo = e.init(&format!("{name}/shared"), base);
        fs::create_dir(repo.join(".trk")).unwrap();
        fs::write(repo.join(".git/info/exclude"), "/.trk/\n").unwrap();
        fs::write(repo.join("origin"), name).unwrap();
        e.git(&repo, &["add", "origin"]);
        e.git(&repo, &["commit", "-qm", "origin"]);
        let manifest = repo.join(".trk/config.toml");
        // The nested pass must see the installation lock but never a DB write lock.
        let verify = format!(
            r#"test "$(cat origin)" = {name} && TRK_ACTOR=human:fixture@example.com "$TEST_TRK" --json queue run --no-gc > "$HOME/{name}.json""#
        );
        fs::write(
            &manifest,
            format!("schema = 2\n[run]\nbase = '{base}'\nverify = '{verify}'\n"),
        )
        .unwrap();
        let issue = e.create(&repo, ".", name, &[]);
        let id = issue["id"].as_str().unwrap();
        let run = e.trk(&e.root, &["run", id, "--foreground"]);
        assert_eq!(run["exit_code"], 0, "{run}");
        let shown = e.trk(&e.root, &["show", id]);
        assert_eq!(shown["state"], "waiting", "{shown}");
        waits.push((repo, issue, name, base, shown["waiting"]["wait_id"].clone()));
        fs::write(
            manifest,
            "schema = 2\n[run]\nbase = 'wrong'\nverify = 'exit 75'\n",
        )
        .unwrap();
    }
    let web = &waits[1].0;
    let pass = data(
        &e.cli(web)
            .env("GIT_DIR", web.join(".git"))
            .env("GIT_WORK_TREE", web)
            .env("TEST_TRK", env!("CARGO_BIN_EXE_trk"))
            .args(["queue", "run", "--no-gc"])
            .output()
            .unwrap(),
    );
    let results = pass["results"].as_array().unwrap();
    assert_eq!(results.len(), 2, "{pass}");
    assert!(results.iter().all(|r| r["result"] == "passed"), "{pass}");
    for (repo, issue, name, base, wait_id) in waits {
        let id = issue["id"].as_str().unwrap();
        assert_eq!(fs::read_to_string(repo.join("delivered")).unwrap(), id);
        let nested: Value =
            serde_json::from_slice(&fs::read(e.root.join(format!("home/{name}.json"))).unwrap())
                .unwrap();
        assert_eq!(nested["data"]["busy"], true, "{nested}");
        let shown = e.trk(&e.root, &["show", id]);
        assert_eq!(shown["state"], "closed");
        let record = &shown["gate_result"];
        assert_eq!(
            record["accepted"]["repository"]["id"],
            issue["repository"]["id"]
        );
        let bindings = &record["evidence"]["observation"]["receipt"]["bindings"];
        assert_eq!(bindings["wait_id"], wait_id);
        assert_eq!(bindings["repository_id"], issue["repository"]["id"]);
        assert_eq!(bindings["repository"], json!(repo.join(".git")));
        assert_eq!(bindings["base"], base);
    }
}

#[test]
fn blockers_satisfied_uses_cross_repository_edges_and_the_original_launcher() {
    let e = Fixture::new();
    managed_fixture(&e, "exit 0");
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    fs::create_dir(web.join(".trk")).unwrap();
    fs::write(
        web.join(".trk/config.toml"),
        r#"schema = 2
[launcher.profiles.shell]
start = ["echo", "web-terminal"]
send = ["sh", "-c", 'echo "$1" >> "$HOME/sent"', "fixture", "{name}"]
exists = ["true"]
"#,
    )
    .unwrap();
    let client = e.create(&web, ".", "Client", &[]);
    let b = client["id"].as_str().unwrap();
    let run = e.trk(&web, &["run", b]);
    let backend = e.create(&api, ".", "Backend", &["--blocks", b]);
    let a = backend["id"].as_str().unwrap();
    data(
        &e.cli(&api)
            .env("TRK_ACTOR", run["actor"].as_str().unwrap())
            .env("TRK_RUN_ID", run["run_id"].as_str().unwrap())
            .env("TRK_AUTHORITY_GENERATION", "1")
            .args([
                "wait",
                b,
                "--gate",
                "blockers-satisfied",
                "--reason",
                "Need API",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(
        e.trk(&web, &["queue", "run", "--no-gc"])["results"],
        json!([])
    );
    e.trk(&api, &["close", a]);
    assert_eq!(
        e.trk(&api, &["queue", "run", "--no-gc"])["results"][0]["result"],
        "pass_woken"
    );
    let resumed = e.trk(&api, &["show", b]);
    assert_eq!(resumed["claim"]["run_id"], run["run_id"]);
    assert_eq!(resumed["claim"]["authority_generation"], 2);
    assert_eq!(
        fs::read_to_string(e.root.join("home/sent")).unwrap(),
        "web-terminal\n"
    );
}

#[test]
fn queue_wakes_only_the_recorded_repository_launcher_and_generation() {
    let e = Fixture::new();
    managed_fixture(&e, "exit 0");
    let api = e.init("api", "main");
    let web = e.init("web", "main");
    let mut waits = Vec::new();
    for (name, repo) in [("api", &api), ("web", &web)] {
        fs::create_dir(repo.join(".trk")).unwrap();
        fs::write(
            repo.join(".trk/config.toml"),
            format!(
                r#"schema = 2
[launcher.profiles.shell]
start = ["echo", "{name}-terminal"]
send = ["sh", "-c", 'echo "$1" >> "$HOME/{name}-sent"', "fixture", "{{name}}"]
exists = ["true"]
"#
            ),
        )
        .unwrap();
        let issue = e.create(repo, ".", name, &[]);
        let id = issue["id"].as_str().unwrap();
        let run = e.trk(&e.root, &["run", id]);
        data(
            &e.cli(&e.root)
                .env("TRK_ACTOR", run["actor"].as_str().unwrap())
                .env("TRK_RUN_ID", run["run_id"].as_str().unwrap())
                .env("TRK_AUTHORITY_GENERATION", "1")
                .args([
                    "wait",
                    id,
                    "--gate",
                    "timer",
                    "--param",
                    "at=\"2026-01-01T00:00:00Z\"",
                    "--reason",
                    "Later",
                ])
                .output()
                .unwrap(),
        );
        waits.push((id.to_owned(), run));
    }
    fs::copy(api.join(".trk/config.toml"), web.join(".trk/config.toml")).unwrap();
    let pass = e.trk(&web, &["queue", "run", "--no-gc"]);
    let restored = e.trk(&web, &["show", &waits[0].0]);
    assert_eq!(restored["claim"]["run_id"], waits[0].1["run_id"], "{pass}");
    assert_eq!(restored["claim"]["authority_generation"], 2);
    assert_eq!(
        fs::read_to_string(e.root.join("home/api-sent")).unwrap(),
        "api-terminal\n"
    );
    assert!(!e.root.join("home/web-sent").exists());
    assert_eq!(
        e.trk(&api, &["show", &waits[1].0])["state"],
        "open",
        "{pass}"
    );
}
