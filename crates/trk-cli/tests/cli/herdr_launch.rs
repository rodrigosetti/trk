use super::*;

struct Herdr {
    e: Env,
    bin: PathBuf,
}

impl Herdr {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let e = Env::named();
        e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(["herdr"]).unwrap();
            config["launcher"]["send_delay"] = 0.into();
            config["launcher"]["send_retries"] = 1.into();
            config["launcher"]["send_retry_delay"] = 0.into();
            config["harnesses"]["omp"]
                .as_table_mut()
                .unwrap()
                .insert("command".into(), "sh".into());
            config["workflows"]["fixture"] = toml::Value::try_from(json!({
                "workspace": "project_root", "deliverable": "notes"
            }))
            .unwrap();
            config["bindings"]["landing"]
                .as_table_mut()
                .unwrap()
                .remove("workflows.fixture");
        });
        let bin = e.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(e.dir.path().join("spaces")).unwrap();
        let prelude = r#"#!/bin/sh
set -eu
cd "$TRK_TEST_HERDR"
program=${0##*/}
mkdir -p "calls/$program"
count=0
[ ! -f "count-$program" ] || count=$(cat "count-$program")
count=$((count + 1))
printf '%s' "$count" > "count-$program"
printf '%s\0' "$@" > "calls/$program/$count"
"#;
        for (name, body) in [
            (
                "herdr-app",
                r#"case "$1" in
ls)
    printf '{"active_space":"focused","spaces":['
    separator=''
    for space in spaces/*; do
        [ -d "$space" ] || continue
        printf '%s{"id":"%s","name":"%s","folder":"%s","machine":%s,"tabs":[' \
            "$separator" "${space##*/}" "$(cat "$space/name")" "$(cat "$space/folder")" "$(cat "$space/machine")"
        tab_separator=''
        for tab in "$space"/tabs/*; do
            [ -d "$tab" ] || continue
            printf '%s{"id":"%s","name":"%s","terminals":[' "$tab_separator" "${tab##*/}" "$(cat "$tab/name")"
            pane_separator=''
            for pane in "$tab"/panes/*; do
                [ -d "$pane" ] || continue
                children='[]'
                if [ -f "$pane/sub-agent-terminal" ]; then
                    children="[{\"terminal\":\"$(cat "$pane/sub-agent-terminal")\"}]"
                fi
                printf '%s{"pane":"%s","terminal":"%s","sub_agents":%s}' \
                    "$pane_separator" "${pane##*/}" "$(cat "$pane/terminal")" "$children"
                pane_separator=','
            done
            printf ']}'
            tab_separator=','
        done
        printf ']}'
        separator=','
    done
    printf ']}'
    ;;
do)
    operation=$2
    shift 2
    case "$operation" in
    space.new|tab.new)
        name='' folder='' space='' tab_name='' machine='' argv=''
        while [ "$#" -gt 0 ]; do
            case "$1" in
            --name) name=$2 ;;
            --folder) folder=$2 ;;
            --space) space=$2 ;;
            --tab) tab_name=$2 ;;
            --machine) machine=$2 ;;
            --argv) argv=$2 ;;
            *) exit 2 ;;
            esac
            shift 2
        done
        [ -n "$name" ] && [ -n "$folder" ] && [ -n "$argv" ]
        launch=0
        [ ! -f launch-count ] || launch=$(cat launch-count)
        launch=$((launch + 1))
        printf '%s' "$launch" > launch-count
        if [ "$operation" = space.new ]; then
            space="created-space-$launch"
            mkdir -p "spaces/$space/tabs"
            printf '%s' "$name" > "spaces/$space/name"
            printf '%s' "$folder" > "spaces/$space/folder"
            printf 'null' > "spaces/$space/machine"
            [ -n "$tab_name" ] || tab_name=Terminal
        else
            [ -d "spaces/$space" ]
            tab_name=$name
        fi
        tab="issue-tab-$launch"
        pane="issue-pane-$launch"
        terminal="worker/terminal-$launch"
        target="spaces/$space/tabs/$tab"
        mkdir -p "$target/panes/$pane"
        printf '%s' "$tab_name" > "$target/name"
        printf '%s' "$terminal" > "$target/panes/$pane/terminal"
        printf '%s' "$folder" > "$target/panes/$pane/cwd"
        case "$TRK_TEST_VISIBILITY" in
        wrong-title) printf 'User renamed tab' > "$target/name" ;;
        sub-agent)
            printf 'unrelated-direct-terminal' > "$target/panes/$pane/terminal"
            printf '%s' "$terminal" > "$target/panes/$pane/sub-agent-terminal"
            ;;
        wrong-tab) tab="wrong-tab" ;;
        wrong-space)
            mkdir -p spaces/misplaced/tabs
            printf 'Misplaced' > spaces/misplaced/name
            printf '%s' "$folder" > spaces/misplaced/folder
            printf 'null' > spaces/misplaced/machine
            mv "$target" spaces/misplaced/tabs/
            ;;
        esac
        if [ -f lose-creation-response ]; then
            printf 'lost creation response\n' >&2
            exit 1
        fi
        printf '{"space":"%s","tab":"%s","pane":"%s","terminal":"%s"}' "$space" "$tab" "$pane" "$terminal"
        ;;
    space.select|tab.select|pane.focus) ;;
    tab.rename)
        [ "$#" = 4 ] && [ "$1" = --id ] && [ "$3" = --name ]
        found=false
        for target in spaces/*/tabs/"$2"; do
            [ -d "$target" ] || continue
            printf '%s' "$4" > "$target/name"
            found=true
        done
        [ "$found" = true ]
        ;;
    space.rename)
        [ "$#" = 4 ] && [ "$1" = --id ] && [ "$3" = --name ]
        [ -d "spaces/$2" ]
        printf '%s' "$4" > "spaces/$2/name"
        ;;
    *) exit 3 ;;
    esac
    ;;
*) exit 4 ;;
esac
"#,
            ),
            (
                "hc",
                r#"case "$1" in
ls)
    if [ -f pause-preflight ]; then
        touch preflight-ready
        attempt=0
        while [ ! -f preflight-continue ]; do
            attempt=$((attempt + 1))
            [ "$attempt" -lt 500 ] || exit 1
            sleep 0.01
        done
    fi
    printf '{"terminals":['
    separator=''
    for pane in spaces/*/tabs/*/panes/*; do
        [ -f "$pane/cwd" ] || continue
        printf '%s{"address":"%s","cwd":"%s","state":"live"}' \
            "$separator" "$(cat "$pane/terminal")" "$(cat "$pane/cwd")"
        separator=','
    done
    printf ']}'
    ;;
send|attach) ;;
*) exit 5 ;;
esac
"#,
            ),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, format!("{prelude}{body}")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { e, bin }
    }

    fn root(&self) -> PathBuf {
        self.e.repo().canonicalize().unwrap()
    }

    fn space(&self, id: &str, name: &str, folder: &Path, machine: Option<&str>) {
        let path = self.e.dir.path().join("spaces").join(id);
        std::fs::create_dir_all(path.join("tabs")).unwrap();
        std::fs::write(path.join("name"), name).unwrap();
        std::fs::write(path.join("folder"), folder.to_str().unwrap()).unwrap();
        std::fs::write(path.join("machine"), json!(machine).to_string()).unwrap();
    }

    fn pane(&self, space: &str, tab: &str, title: &str, pane: &str, terminal: &str) {
        let tab = self
            .e
            .dir
            .path()
            .join("spaces")
            .join(space)
            .join("tabs")
            .join(tab);
        let path = tab.join("panes").join(pane);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(tab.join("name"), title).unwrap();
        std::fs::write(path.join("terminal"), terminal).unwrap();
        let folder =
            std::fs::read_to_string(self.e.dir.path().join("spaces").join(space).join("folder"))
                .unwrap();
        std::fs::write(path.join("cwd"), folder).unwrap();
    }

    fn pane_cwd(&self, space: &str, tab: &str, pane: &str, cwd: &Path) {
        let path = self
            .e
            .dir
            .path()
            .join("spaces")
            .join(space)
            .join("tabs")
            .join(tab)
            .join("panes")
            .join(pane)
            .join("cwd");
        std::fs::write(path, cwd.to_str().unwrap()).unwrap();
    }

    fn cmd(&self) -> Command {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut command = self.e.cmd();
        command
            .env("PATH", path)
            .env("TRK_TEST_HERDR", self.e.dir.path())
            .env("TRK_TEST_VISIBILITY", "")
            .env_remove("TRK_HERDR_SPACE")
            .env_remove("HC_TERMINAL_ID");
        command
    }

    fn ok(&self, args: &[&str]) -> Value {
        resume::success(self.cmd(), args)
    }

    fn issue(&self, title: &str) -> String {
        self.e.create(&[title, "--type", "research"])
    }

    fn launch(&self, id: &str) -> Value {
        self.ok(&["run", id, "--harness", "harnesses.omp"])
    }

    fn calls(&self, program: &str) -> Vec<Vec<String>> {
        let path = self.e.dir.path().join("calls").join(program);
        if !path.exists() {
            return Vec::new();
        }
        let mut files: Vec<_> = std::fs::read_dir(path)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        files.sort_by_key(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .parse::<usize>()
                .unwrap()
        });
        files
            .iter()
            .map(|path| {
                let bytes = std::fs::read(path).unwrap();
                bytes[..bytes.len() - 1]
                    .split(|byte| *byte == 0)
                    .map(|arg| String::from_utf8(arg.to_vec()).unwrap())
                    .collect()
            })
            .collect()
    }

    fn creations(&self) -> Vec<Vec<String>> {
        self.calls("herdr-app")
            .into_iter()
            .filter(|args| args[0] == "do" && matches!(args[1].as_str(), "space.new" | "tab.new"))
            .collect()
    }

    fn text(&self, path: &str) -> String {
        std::fs::read_to_string(self.e.dir.path().join(path)).unwrap()
    }

    fn assert_claim(&self, id: &str, terminal: &str) {
        let issue = self.e.ok(&["show", id]);
        assert_eq!(issue["claim"]["terminal"], terminal);
        assert_eq!(issue["claim"]["launcher"], "herdr");
    }
}

fn option<'a>(args: &'a [String], flag: &str) -> &'a str {
    let index = args
        .iter()
        .position(|arg| arg == flag)
        .unwrap_or_else(|| panic!("missing {flag}: {args:?}"));
    &args[index + 1]
}

fn assert_shell_argv(args: &[String]) {
    let command_line: Value = serde_json::from_str(option(args, "--argv")).unwrap();
    assert_eq!(command_line[0], "sh");
    assert_eq!(command_line[1], "-c");
    assert!(command_line[2].as_str().unwrap().contains("TRK_ACTOR"));
}

#[test]
fn herdr_shared_launches_use_exact_local_primary_folder_not_focus_or_name() {
    let ui = Herdr::new();
    ui.space("project", "User renamed checkout", &ui.root(), None);
    ui.pane(
        "project",
        "dashboard",
        "Dashboard",
        "dashboard-pane",
        "dashboard-terminal",
    );
    ui.pane(
        "project",
        "dashboard",
        "Dashboard",
        "split-pane",
        "user-split-terminal",
    );
    ui.space("focused", "repo", &ui.e.dir.path().join("other"), None);
    ui.space("remote", "repo", &ui.root(), Some("remote-host"));
    ui.space("prefix", "repo", &ui.root().join("nested"), None);
    let first = ui.issue("Review ownership");
    let second = ui.issue("Review routing");
    let launched = ui.launch(&first);
    let linked = ui.e.dir.path().join("linked");
    assert!(
        StdCommand::new("git")
            .current_dir(ui.root())
            .args(["worktree", "add", "-q", "-b", "side"])
            .arg(&linked)
            .status()
            .unwrap()
            .success()
    );
    let mut command = ui.cmd();
    command.current_dir(linked);
    let other = resume::success(command, &["run", &second, "--harness", "harnesses.omp"]);
    assert_eq!(launched["placement"]["status"], "visible");
    assert_eq!(other["placement"]["status"], "visible");
    assert_eq!(launched["placement"]["space"], "project");
    assert_eq!(other["placement"]["space"], "project");
    let calls = ui.creations();
    assert_eq!(calls.len(), 2);
    for (args, title) in calls.iter().zip(["Review ownership", "Review routing"]) {
        assert_eq!(args[1], "tab.new");
        assert_eq!(option(args, "--space"), "project");
        assert_eq!(option(args, "--name"), title);
        assert_eq!(
            Path::new(option(args, "--folder")).canonicalize().unwrap(),
            ui.root()
        );
        assert_shell_argv(args);
    }
    ui.assert_claim(&first, "worker/terminal-1");
    ui.assert_claim(&second, "worker/terminal-2");
    assert_eq!(ui.text("spaces/project/name"), "User renamed checkout");
    assert_eq!(
        ui.text("spaces/project/tabs/dashboard/panes/dashboard-pane/terminal"),
        "dashboard-terminal"
    );
    assert_eq!(
        ui.text("spaces/project/tabs/dashboard/panes/split-pane/terminal"),
        "user-split-terminal"
    );
    assert!(ui.e.ok(&["show", &first])["claim"]["worktree"].is_null());
    assert!(!ui.e.trk_dir().join("worktrees").join(&first).exists());
}

#[test]
fn herdr_first_shared_launch_creates_project_with_named_first_tab_then_reuses_it() {
    let ui = Herdr::new();
    ui.space("remote", "repo", &ui.root(), Some("remote-host"));
    let first = ui.issue("First review");
    let second = ui.issue("Second review");
    assert_eq!(ui.launch(&first)["placement"]["status"], "visible");
    assert_eq!(ui.launch(&second)["placement"]["status"], "visible");
    let calls = ui.creations();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0][1], "space.new");
    assert_eq!(
        option(&calls[0], "--name"),
        ui.root().file_name().unwrap().to_str().unwrap()
    );
    assert_eq!(option(&calls[0], "--folder"), ui.root().to_str().unwrap());
    assert_eq!(option(&calls[0], "--tab"), "First review");
    assert_eq!(option(&calls[0], "--machine"), "");
    assert_shell_argv(&calls[0]);
    assert_eq!(calls[1][1], "tab.new");
    assert_eq!(option(&calls[1], "--space"), "created-space-1");
    assert_eq!(option(&calls[1], "--name"), "Second review");
    assert_eq!(
        ui.text("spaces/created-space-1/tabs/issue-tab-1/name"),
        "First review"
    );
    assert_eq!(
        ui.text("spaces/created-space-1/tabs/issue-tab-2/name"),
        "Second review"
    );
    ui.assert_claim(&first, "worker/terminal-1");
    ui.assert_claim(&second, "worker/terminal-2");
    assert!(ui.calls("hc").iter().all(|args| args[0] != "run"));
}

#[test]
fn herdr_nested_directories_reuse_one_repository_space() {
    let ui = Herdr::new();
    let api = ui.root().join("services/api's folder");
    let web = ui.root().join("services/web");
    let run = |cwd: &Path, args: &[&str]| {
        let mut command = ui.cmd();
        command
            .current_dir(cwd)
            .env("TRK_HERDR_SPACE", "created-space-1");
        resume::success(command, args)
    };
    for project in [&api, &web] {
        std::fs::create_dir_all(project.join("src")).unwrap();
    }
    let alias = ui.e.dir.path().join("api-alias");
    std::os::unix::fs::symlink(api.join("src"), &alias).unwrap();
    for (index, (project, title, space)) in [
        (&api, "First API review", "created-space-1"),
        (&api, "Second API review", "created-space-1"),
        (&web, "First web review", "created-space-1"),
        (&web, "Second web review", "created-space-1"),
        (&ui.root(), "Repository review", "created-space-1"),
    ]
    .into_iter()
    .enumerate()
    {
        let issue = run(
            project,
            &["create", "--repo", ".", title, "--type", "research"],
        );
        let id = issue["id"].as_str().unwrap();
        let launched = run(project, &["run", id, "--harness", "harnesses.omp"]);
        assert_eq!(launched["placement"]["status"], "visible");
        assert_eq!(launched["placement"]["space"], space);
        let shown = run(project, &["show", id]);
        assert_eq!(
            shown["claim"]["terminal"],
            format!("worker/terminal-{}", index + 1)
        );
        let calls = ui.creations();
        let call = &calls[index];
        assert_eq!(option(call, "--folder"), ui.root().to_str().unwrap());
        if index != 0 {
            assert_eq!(call[1], "tab.new");
            assert_eq!(option(call, "--space"), space);
            assert_eq!(option(call, "--name"), title);
        } else {
            assert_eq!(call[1], "space.new");
            assert_eq!(option(call, "--tab"), title);
        }
        if index == 0 {
            ui.pane_cwd(space, "issue-tab-1", "issue-pane-1", &alias);
        }
    }
}

#[test]
fn herdr_matching_dashboard_origin_disambiguates_exact_local_spaces() {
    let ui = Herdr::new();
    ui.space("duplicate", "repo", &ui.root(), None);
    ui.space("origin", "Dashboard project", &ui.root(), None);
    let id = ui.issue("Dashboard review");
    let mut command = ui.cmd();
    command.env("TRK_HERDR_SPACE", "origin");
    let launched = resume::success(command, &["run", &id, "--harness", "harnesses.omp"]);
    assert_eq!(launched["placement"]["space"], "origin");
    let calls = ui.creations();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][1], "tab.new");
    assert_eq!(option(&calls[0], "--space"), "origin");
}

#[test]
fn herdr_swapped_creation_folders_use_live_project_and_exact_dashboard_origin() {
    for origin in [Some("origin"), None] {
        let ui = Herdr::new();
        let other = ui.e.dir.path().join("other-project");
        std::fs::create_dir(&other).unwrap();
        let nested = ui.root().join("nested");
        std::fs::create_dir(&nested).unwrap();
        let alias = ui.e.dir.path().join("project-alias");
        std::os::unix::fs::symlink(&nested, &alias).unwrap();
        ui.space("origin", "Unrelated display name", &other, None);
        ui.space("duplicate", "Project display name", &ui.root(), None);
        for space in ["origin", "duplicate"] {
            ui.pane(
                space,
                "first",
                "First",
                "lead",
                &format!("{space}-terminal"),
            );
            ui.pane_cwd(space, "first", "lead", &alias);
            ui.pane(
                space,
                "second",
                "Second",
                "later",
                &format!("{space}-later"),
            );
            ui.pane_cwd(space, "second", "later", &other);
        }
        let id = ui.issue("Review swapped spaces");
        let mut command = ui.cmd();
        if let Some(origin) = origin {
            command.env("TRK_HERDR_SPACE", origin);
            let launched = resume::success(command, &["run", &id, "--harness", "harnesses.omp"]);
            assert_eq!(launched["placement"]["status"], "visible");
            assert_eq!(launched["placement"]["space"], origin);
            let calls = ui.creations();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0][1], "tab.new");
            assert_eq!(option(&calls[0], "--space"), origin);
        } else {
            let output = command
                .args(["--json", "run", &id, "--harness", "harnesses.omp"])
                .output()
                .unwrap();
            assert!(!output.status.success());
            let response: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert!(
                response["error"]["message"]
                    .as_str()
                    .unwrap()
                    .contains("several local Herdr spaces")
            );
            assert_eq!(ui.creations(), [] as [Vec<String>; 0]);
        }
    }
}

#[test]
fn herdr_live_unqualified_project_never_falls_back_to_creation_folder() {
    for linked in [false, true] {
        let ui = Herdr::new();
        let elsewhere = ui.e.dir.path().join("elsewhere");
        if linked {
            assert!(
                StdCommand::new("git")
                    .current_dir(ui.root())
                    .args(["worktree", "add", "-q", "-b", "side"])
                    .arg(&elsewhere)
                    .status()
                    .unwrap()
                    .success()
            );
        } else {
            std::fs::create_dir(&elsewhere).unwrap();
        }
        ui.space("stale", "Project", &ui.root(), None);
        ui.pane("stale", "first", "First", "lead", "stale-terminal");
        ui.pane_cwd("stale", "first", "lead", &elsewhere);
        let id = ui.issue("Review current project");
        let mut command = ui.cmd();
        command.env("TRK_HERDR_SPACE", "stale");
        let launched = resume::success(command, &["run", &id, "--harness", "harnesses.omp"]);
        assert_eq!(launched["placement"]["status"], "visible");
        let calls = ui.creations();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0][1], "space.new");
    }
}

#[test]
fn herdr_mismatched_dashboard_origins_fall_back_to_exact_local_folder() {
    for origin in ["wrong-folder", "remote", "missing"] {
        let ui = Herdr::new();
        ui.space("project", "Project", &ui.root(), None);
        ui.space(
            "wrong-folder",
            "repo",
            &ui.e.dir.path().join("elsewhere"),
            None,
        );
        ui.space("remote", "repo", &ui.root(), Some("remote-host"));
        let id = ui.issue("Review correct checkout");
        let mut command = ui.cmd();
        command.env("TRK_HERDR_SPACE", origin);
        let launched = resume::success(command, &["run", &id, "--harness", "harnesses.omp"]);
        assert_eq!(launched["placement"]["space"], "project", "{origin}");
        let calls = ui.creations();
        assert_eq!(calls.len(), 1);
        assert_eq!(option(&calls[0], "--space"), "project");
    }
}

#[test]
fn herdr_ambiguous_local_project_spaces_fail_without_launching() {
    for origin in [None, Some("remote")] {
        let ui = Herdr::new();
        ui.space("first", "First", &ui.root(), None);
        ui.space("second", "Second", &ui.root(), None);
        ui.space("remote", "repo", &ui.root(), Some("remote-host"));
        let id = ui.issue("Ambiguous review");
        let mut command = ui.cmd();
        if let Some(origin) = origin {
            command.env("TRK_HERDR_SPACE", origin);
        }
        let output = command
            .args(["--json", "run", &id, "--harness", "harnesses.omp"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "internal");
        assert_eq!(ui.creations(), [] as [Vec<String>; 0]);
        assert!(ui.calls("hc").iter().all(|args| args == &["ls", "--json"]));
    }
}

#[test]
fn herdr_failure_evidence_releases_only_proven_preflight_admissions() {
    for worker in [false, true] {
        for uncertain in [false, true] {
            let ui = Herdr::new();
            if worker {
                let config = ui.e.trk_dir().join("config.toml");
                let mut file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(config)
                    .unwrap();
                writeln!(
                    file,
                    "\n[workers.research]\nquery = 'type=research'\nslots = 1"
                )
                .unwrap();
            }
            ui.space("first", "First", &ui.root(), None);
            ui.space("second", "Second", &ui.root(), None);
            let id = ui.issue("Launch failure evidence");
            let mut command = ui.cmd();
            if uncertain {
                command.env("TRK_HERDR_SPACE", "first");
                std::fs::write(ui.e.dir.path().join("lose-creation-response"), "").unwrap();
            }
            let args = if worker {
                vec!["worker", "tick", "research"]
            } else {
                vec!["run", id.as_str(), "--harness", "harnesses.omp"]
            };
            let output = command.args(["--json"]).args(&args).output().unwrap();
            assert!(
                !output.status.success(),
                "worker={worker} uncertain={uncertain}: {output:?}"
            );
            let response: Value = serde_json::from_slice(&output.stdout).unwrap();
            let issue = ui.e.ok(&["show", &id, "--with", "runs,claims"]);
            let run = &issue["runs"][0];
            let log = ui.e.ok(&["log", &id]);
            assert!(
                log.to_string().contains("launch_failure"),
                "{response:#}\n{log:#}"
            );
            assert_eq!(ui.creations().len(), usize::from(uncertain));
            assert_eq!(
                issue["state"],
                if uncertain { "claimed" } else { "open" },
                "{response:#}\n{issue:#}"
            );
            assert_eq!(run["phase"], if uncertain { "launching" } else { "ended" });
            assert_eq!(issue["claim"].is_null(), !uncertain);
            assert_eq!(issue["claims"][0]["released_at"].is_string(), !uncertain);
            let response_text = response.to_string();
            assert!(
                response_text.contains(run["id"].as_str().unwrap()),
                "{response:#}"
            );
            if uncertain {
                assert!(response_text.contains("unconfirmed"));
                assert!(response_text.contains("trk sessions"));
                assert!(response_text.contains("do not retry"));
                // A second invocation must not create a duplicate.
                let retry = ui.cmd().args(["--json"]).args(&args).output().unwrap();
                if !worker {
                    assert!(!retry.status.success());
                }
                assert_eq!(ui.creations().len(), 1);
            } else {
                assert!(response_text.contains("not launched"));
                assert_eq!(issue["derived"]["ready"], true);
            }
            if worker {
                let preview = ui.ok(&["worker", "tick", "research", "--dry-run"]);
                assert_eq!(preview["occupied"], u64::from(uncertain), "{preview:#}");
                if !uncertain {
                    assert_eq!(preview["attempts"], json!([]));
                }
            }
            if !uncertain {
                // Fix only the dashboard origin: retry needs no manual release or reap.
                let mut retry = ui.cmd();
                retry.env("TRK_HERDR_SPACE", "first");
                let launched = resume::success(retry, &args);
                assert_eq!(ui.creations().len(), 1, "{launched:#}");
                let issue = ui.e.ok(&["show", &id, "--with", "runs,claims"]);
                assert_eq!(issue["state"], "claimed");
                assert_eq!(issue["runs"][1]["phase"], "started");
                ui.assert_claim(&id, "worker/terminal-1");
            }
        }
    }
}

#[test]
fn launch_completion_preserves_replacement_admissions() {
    for stage in ["preflight", "prepare", "bind"] {
        for replacement in ["original", "different", "same"] {
            let same_actor = replacement == "same";
            let ui = Herdr::new();
            if stage == "prepare" {
                use std::os::unix::fs::PermissionsExt;
                ui.e.configure(|config| {
                    config["workflows"]["fixture"] = toml::Value::try_from(json!({
                        "extends": "std.workflows.repository_change"
                    }))
                    .unwrap();
                    config["bindings"]["landing"]
                        .as_table_mut()
                        .unwrap()
                        .insert(
                            "workflows.fixture".into(),
                            "std.landings.local_merge".into(),
                        );
                });
                let git = ui.bin.join("git");
                std::fs::write(
                    &git,
                    r#"#!/bin/sh
if [ "$3" = worktree ] && [ "$4" = add ]; then
    touch "$TRK_TEST_HERDR/preflight-ready"
    attempt=0
    while [ ! -f "$TRK_TEST_HERDR/preflight-continue" ]; do
        attempt=$((attempt + 1))
        [ "$attempt" -lt 500 ] || exit 1
        sleep 0.01
    done
    echo 'worktree creation refused' >&2
    exit 1
fi
exec "$TRK_TEST_REAL_GIT" "$@"
"#,
                )
                .unwrap();
                std::fs::set_permissions(git, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            ui.space("first", "First", &ui.root(), None);
            if stage == "preflight" {
                ui.space("second", "Second", &ui.root(), None);
            }
            let id = ui.issue("Concurrent launch authority");
            std::fs::write(ui.e.dir.path().join("pause-preflight"), "").unwrap();
            let mut command = ui.cmd();
            let real_git = std::env::split_paths(&std::env::var_os("PATH").unwrap())
                .map(|path| path.join("git"))
                .find(|path| path.is_file())
                .unwrap();
            command.env("TRK_TEST_REAL_GIT", real_git);
            command.args(["--json", "run", &id, "--harness", "harnesses.omp"]);
            let launch = std::thread::spawn(move || command.output().unwrap());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !ui.e.dir.path().join("preflight-ready").exists() {
                assert!(
                    std::time::Instant::now() < deadline,
                    "launch did not pause: {:?}",
                    launch.join().unwrap()
                );
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            let original = ui.e.ok(&["show", &id]);
            let actor = original["claim"]["actor"].as_str().unwrap();
            if same_actor {
                let mut wait = ui.e.cmd();
                wait.env("TRK_ACTOR", actor);
                resume::success(wait, &["wait", &id, "--reason", "Test newer generation"]);
                let mut resume = ui.e.cmd();
                resume.env("TRK_ACTOR", actor);
                resume::success(
                    resume,
                    &[
                        "resume",
                        &id,
                        "--chat-reply",
                        "--message",
                        "Continue the test",
                    ],
                );
            } else if replacement == "different" {
                let mut release = ui.e.cmd();
                release.env("TRK_ACTOR", actor);
                resume::success(release, &["release", &id]);
                let mut claim = ui.e.cmd();
                claim.env("TRK_ACTOR", "agent:omp:newer-session");
                resume::success(claim, &["claim", &id]);
            }
            let before = ui.e.ok(&["show", &id])["claim"].clone();
            std::fs::write(ui.e.dir.path().join("preflight-continue"), "").unwrap();
            let output = launch.join().unwrap();
            assert_eq!(output.status.success(), stage == "bind", "{output:?}");
            let issue = ui.e.ok(&["show", &id, "--with", "runs,claims"]);
            if replacement == "original" && stage != "bind" {
                assert_eq!(issue["state"], "open", "{stage}");
                assert!(issue["claim"].is_null());
                assert_eq!(issue["runs"][0]["phase"], "ended");
            } else {
                assert_eq!(issue["state"], "claimed", "{stage}, {replacement}");
                if replacement == "original" {
                    assert_eq!(issue["claim"]["terminal"], "worker/terminal-1");
                } else {
                    assert_eq!(issue["claim"], before, "{stage}, {replacement}");
                }
                assert_eq!(
                    issue["runs"][0]["phase"],
                    if replacement == "different" {
                        "ended"
                    } else {
                        "started"
                    }
                );
            }
            if same_actor {
                assert_eq!(issue["claim"]["authority_generation"], 2);
            }
            assert_eq!(ui.creations().len(), usize::from(stage == "bind"));
        }
    }
}

#[test]
fn herdr_dedicated_worktree_launch_still_creates_issue_named_space() {
    let ui = Herdr::new();
    ui.e.configure(|config| {
        config["workflows"]["fixture"] = toml::Value::try_from(json!({
            "extends": "std.workflows.repository_change"
        }))
        .unwrap();
        config["bindings"]["landing"]
            .as_table_mut()
            .unwrap()
            .insert(
                "workflows.fixture".into(),
                "std.landings.local_merge".into(),
            );
    });
    ui.space("project", "Project", &ui.root(), None);
    let id = ui.e.create(&["Implement isolated change"]);
    let mut command = ui.cmd();
    command.env("TRK_HERDR_SPACE", "project");
    let launched = resume::success(
        command,
        &["run", &id, "--harness", "harnesses.omp", "--full"],
    );
    assert_eq!(launched["placement"]["status"], "visible");
    let calls = ui.creations();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][1], "space.new");
    assert_eq!(option(&calls[0], "--name"), "Implement isolated change");
    assert_eq!(
        Path::new(option(&calls[0], "--folder")),
        Path::new(launched["plan"]["workspace"]["worktree"].as_str().unwrap())
    );
    assert!(
        !calls[0]
            .iter()
            .any(|arg| arg == "--tab" || arg == "--space")
    );
    assert_shell_argv(&calls[0]);
    assert_ne!(launched["placement"]["space"], "project");
    assert_eq!(ui.text("spaces/project/name"), "Project");
    ui.assert_claim(&id, "worker/terminal-1");
}

#[test]
fn herdr_shared_visibility_requires_named_tab_and_direct_returned_terminal() {
    for failure in ["wrong-title", "sub-agent", "wrong-tab", "wrong-space"] {
        let ui = Herdr::new();
        ui.space("project", "Project", &ui.root(), None);
        let id = ui.issue("Visible review");
        let mut command = ui.cmd();
        command.env("TRK_TEST_VISIBILITY", failure);
        let launched = resume::success(command, &["run", &id, "--harness", "harnesses.omp"]);
        assert_eq!(
            launched["placement"]["status"], "failed",
            "{failure}: {launched:#}"
        );
        assert_eq!(ui.creations().len(), 1);
        ui.assert_claim(&id, "worker/terminal-1");
    }
}

#[test]
fn herdr_shared_focus_send_attach_and_wake_keep_each_exact_returned_address() {
    let ui = Herdr::new();
    ui.space("project", "Project", &ui.root(), None);
    ui.pane(
        "project",
        "dashboard",
        "Dashboard",
        "dashboard-pane",
        "dashboard-terminal",
    );
    let first = ui.issue("First live review");
    let second = ui.issue("Second live review");
    let gate = ui.e.gate(&second, "echo exact wake evidence; exit 1");
    ui.launch(&first);
    // An upgrade leaves old mods on disk. Neither launching nor steering
    // an existing session may require, refresh or remove those files.
    let mods = ui.e.dir.path().join("home/.config/herdr-app/mods");
    assert!(!mods.exists());
    let panel = mods.join("trk/main.js");
    std::fs::create_dir_all(panel.parent().unwrap()).unwrap();
    std::fs::write(&panel, "personal edits").unwrap();
    ui.launch(&second);
    assert_eq!(std::fs::read_to_string(&panel).unwrap(), "personal edits");
    let archived = ui.e.dir.path().join("archived-mods");
    std::fs::rename(&mods, &archived).unwrap();
    ui.ok(&["send", &first, "only first"]);
    ui.ok(&["send", &second, "only second"]);
    ui.ok(&["attach", &first]);
    let mut command = ui.cmd();
    command.env("HC_TERMINAL_ID", "dashboard-terminal");
    resume::success(command, &["attach", &second]);

    ui.e.wait_named(&second, &gate, &[]);
    let checked = ui.ok(&["queue", "run", &second]);
    assert_eq!(checked["results"][0]["result"], "woken");
    let hc = ui.calls("hc");
    assert!(
        hc.iter()
            .any(|args| args == &["attach", "worker/terminal-1"])
    );
    for (text, terminal) in [
        ("only first", "worker/terminal-1"),
        ("only second", "worker/terminal-2"),
        ("exact wake evidence", "worker/terminal-2"),
    ] {
        let messages: Vec<_> = hc
            .iter()
            .filter(|args| args[0] == "send" && args[2].contains(text))
            .collect();
        assert_eq!(messages.len(), 1, "{text}: {hc:?}");
        assert_eq!(messages[0][1], terminal);
    }
    let herdr = ui.calls("herdr-app");
    assert!(
        herdr
            .iter()
            .any(|args| args == &["do", "space.select", "--id", "project"])
    );
    assert!(
        herdr
            .iter()
            .any(|args| args == &["do", "tab.select", "--id", "issue-tab-2"])
    );
    assert!(
        herdr
            .iter()
            .any(|args| args == &["do", "pane.focus", "--terminal", "worker/terminal-2"])
    );
    assert!(
        !hc.iter()
            .any(|args| args == &["attach", "worker/terminal-2"])
    );
    assert_eq!(ui.creations().len(), 2);
    ui.assert_claim(&first, "worker/terminal-1");
    ui.assert_claim(&second, "worker/terminal-2");
    assert!(!mods.exists());
    assert_eq!(
        std::fs::read_to_string(archived.join("trk/main.js")).unwrap(),
        "personal edits"
    );
}

#[test]
fn herdr_ordinary_close_marks_only_the_issue_tab_in_shared_project_space() {
    let ui = Herdr::new();
    ui.space("project", "User named project", &ui.root(), None);
    ui.pane(
        "project",
        "dashboard",
        "Dashboard",
        "dashboard-pane",
        "dashboard-terminal",
    );
    ui.pane(
        "project",
        "dashboard",
        "Dashboard",
        "split-pane",
        "user-split-terminal",
    );
    let first = ui.issue("Completed review");
    let second = ui.issue("Still working");
    ui.launch(&first);
    ui.launch(&second);
    ui.ok(&["close", &first, "--force"]);
    assert_eq!(ui.e.ok(&["show", &first])["state"], "closed");
    assert_eq!(ui.e.ok(&["show", &second])["state"], "claimed");
    assert_eq!(ui.text("spaces/project/name"), "User named project");
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-1/name"),
        "[closed] Completed review"
    );
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-2/name"),
        "Still working"
    );
    assert_eq!(ui.text("spaces/project/tabs/dashboard/name"), "Dashboard");
    assert_eq!(
        ui.text("spaces/project/tabs/dashboard/panes/split-pane/terminal"),
        "user-split-terminal"
    );
    let calls = ui.calls("herdr-app");
    assert!(calls.iter().any(|args| args
        == &[
            "do",
            "tab.rename",
            "--id",
            "issue-tab-1",
            "--name",
            "[closed] Completed review"
        ]));
    assert!(!calls.iter().any(|args| args[0] == "do"
        && matches!(
            args[1].as_str(),
            "space.rename" | "space.close" | "pane.close"
        )));
}

#[test]
fn herdr_agent_cli_close_marks_only_its_shared_issue_tab() {
    let ui = Herdr::new();
    ui.space("project", "Project", &ui.root(), None);
    let first = ui.issue("Agent review complete");
    let second = ui.issue("Other review");
    let launched = ui.launch(&first);
    ui.launch(&second);
    let actor = launched["actor"].as_str().unwrap();
    let claim = ui.e.ok(&["show", &first])["claim"].clone();
    let path = std::env::join_paths(
        std::iter::once(ui.bin.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let output = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"))
        .current_dir(ui.e.repo())
        .env("PATH", path)
        .env("TRK_TEST_HERDR", ui.e.dir.path())
        .env("HOME", ui.e.dir.path().join("home"))
        .env("TRK_USER_DIR", ui.e.user_dir())
        .env("TRK_HOME", ui.e.trk_dir())
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env("TRK_ACTOR", actor)
        .env("TRK_RUN_ID", claim["run_id"].as_str().unwrap())
        .env(
            "TRK_AUTHORITY_GENERATION",
            claim["authority_generation"].to_string(),
        )
        .env_remove("TRK_DIR")
        .env_remove("HC_TERMINAL_ID")
        .args(["--json", "close", &first, "--message", "Review finished"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(ui.e.ok(&["show", &first])["state"], "closed");
    assert_eq!(ui.e.ok(&["show", &second])["state"], "claimed");
    assert_eq!(ui.text("spaces/project/name"), "Project");
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-1/name"),
        "[closed] Agent review complete"
    );
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-2/name"),
        "Other review"
    );
}
