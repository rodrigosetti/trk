use super::*;

struct Herdr {
    e: Env,
    bin: PathBuf,
}

impl Herdr {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let e = Env::named();
        e.set_config("use = [\"herdr\", \"hc\"]", "use = [\"herdr\"]");
        e.set_config("command = \"omp\"", "command = \"sh\"");
        e.set_config("send_delay = 5", "send_delay = 0");
        e.set_config("send_retries = 10", "send_retries = 1");
        e.set_config("send_retry_delay = 3", "send_retry_delay = 0");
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
        self.ok(&["run", id, "--harness", "omp"])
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
    let argv: Value = serde_json::from_str(option(args, "--argv")).unwrap();
    assert_eq!(argv[0], "sh");
    assert_eq!(argv[1], "-c");
    assert!(argv[2].as_str().unwrap().contains("TRK_ACTOR"));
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
    let other = resume::success(command, &["run", &second, "--harness", "omp"]);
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
fn herdr_nested_trackers_reuse_separate_project_spaces_in_one_repository() {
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
        run(project, &["--dir", ".trk", "install"]);
        std::fs::copy(
            ui.e.trk_dir().join("config.toml"),
            project.join(".trk/config.toml"),
        )
        .unwrap();
    }
    let alias = ui.e.dir.path().join("api-alias");
    std::os::unix::fs::symlink(api.join("src"), &alias).unwrap();
    for (index, (project, title, space)) in [
        (&api, "First API review", "created-space-1"),
        (&api, "Second API review", "created-space-1"),
        (&web, "First web review", "created-space-3"),
        (&web, "Second web review", "created-space-3"),
        (&ui.root(), "Repository review", "created-space-5"),
    ]
    .into_iter()
    .enumerate()
    {
        let issue = run(project, &["create", title, "--type", "research"]);
        let id = issue["id"].as_str().unwrap();
        let launched = run(project, &["run", id, "--harness", "omp"]);
        assert_eq!(launched["placement"]["status"], "visible");
        assert_eq!(launched["placement"]["space"], space);
        let shown = run(project, &["show", id]);
        assert_eq!(
            shown["claim"]["terminal"],
            format!("worker/terminal-{}", index + 1)
        );
        let calls = ui.creations();
        let call = &calls[index];
        assert_eq!(option(call, "--folder"), project.to_str().unwrap());
        if index == 1 || index == 3 {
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
    let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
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
            let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
            assert_eq!(launched["placement"]["status"], "visible");
            assert_eq!(launched["placement"]["space"], origin);
            let calls = ui.creations();
            assert_eq!(calls.len(), 1);
            assert_eq!(calls[0][1], "tab.new");
            assert_eq!(option(&calls[0], "--space"), origin);
        } else {
            let output = command
                .args(["--json", "run", &id, "--harness", "omp"])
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
            assert!(ui.creations().is_empty());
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
        let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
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
        let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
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
            .args(["--json", "run", &id, "--harness", "omp"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["ok"], false);
        assert_eq!(response["error"]["code"], "internal");
        assert!(ui.creations().is_empty());
        assert!(ui.calls("hc").iter().all(|args| args == &["ls", "--json"]));
    }
}

#[test]
fn herdr_dedicated_worktree_launch_still_creates_issue_named_space() {
    let ui = Herdr::new();
    ui.space("project", "Project", &ui.root(), None);
    let id = ui.e.create(&["Implement isolated change"]);
    let mut command = ui.cmd();
    command.env("TRK_HERDR_SPACE", "project");
    let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
    assert_eq!(launched["placement"]["status"], "visible");
    let calls = ui.creations();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][1], "space.new");
    assert_eq!(option(&calls[0], "--name"), "Implement isolated change");
    assert_eq!(
        option(&calls[0], "--folder"),
        launched["worktree"].as_str().unwrap()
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
        let launched = resume::success(command, &["run", &id, "--harness", "omp"]);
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
    ui.launch(&first);
    let launched = ui.launch(&second);
    ui.ok(&["send", &first, "only first"]);
    ui.ok(&["send", &second, "only second"]);
    ui.ok(&["attach", &first]);
    let mut command = ui.cmd();
    command.env("HC_TERMINAL_ID", "dashboard-terminal");
    resume::success(command, &["attach", &second]);

    let mut store = trk_core::Store::open(
        &ui.e.trk_dir().join("trk.db"),
        trk_core::StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        },
    )
    .unwrap();
    store
        .write(launched["actor"].as_str().unwrap(), false, |context| {
            context.patch_actor_meta(
                launched["actor"].as_str().unwrap(),
                json!({"mcp_pid": std::process::id(), "mcp_host": local_host()}),
            )
        })
        .unwrap();
    ui.e.ok(&[
        "wait",
        &second,
        "--force",
        "-c",
        "echo exact wake evidence; exit 1",
    ]);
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
fn herdr_mcp_close_marks_only_its_shared_issue_tab() {
    let ui = Herdr::new();
    ui.space("project", "Project", &ui.root(), None);
    let first = ui.issue("MCP review complete");
    let second = ui.issue("Other review");
    let launched = ui.launch(&first);
    ui.launch(&second);
    let actor = launched["actor"].as_str().unwrap();
    let path = std::env::join_paths(
        std::iter::once(ui.bin.clone())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut child = StdCommand::new(assert_cmd::cargo::cargo_bin("trk"))
        .current_dir(ui.e.repo())
        .env("PATH", path)
        .env("TRK_TEST_HERDR", ui.e.dir.path())
        .env("HOME", ui.e.dir.path().join("home"))
        .env("TRK_USER_DIR", ui.e.user_dir())
        .env("TRK_NOW", "2026-11-20T10:00:00Z")
        .env_remove("TRK_DIR")
        .env_remove("HC_TERMINAL_ID")
        .args([
            "mcp",
            "--issue",
            &first,
            "--actor",
            actor,
            "--agent",
            "researcher",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    for (id, method, params) in [
        (
            1,
            "initialize",
            json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "herdr-close", "version": "1"}}),
        ),
        (
            2,
            "tools/call",
            json!({"name": "close", "arguments": {"reason": "done", "note": "Review finished"}}),
        ),
    ] {
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
        )
        .unwrap();
        loop {
            let mut line = String::new();
            assert!(stdout.read_line(&mut line).unwrap() > 0, "MCP closed");
            let response: Value = serde_json::from_str(&line).unwrap();
            if response["id"] == id {
                assert!(response.get("error").is_none(), "{response}");
                assert_ne!(response["result"]["isError"], true, "{response}");
                break;
            }
        }
        if id == 1 {
            writeln!(
                stdin,
                "{}",
                json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
            )
            .unwrap();
        }
    }
    drop(stdin);
    assert!(child.wait().unwrap().success());
    assert_eq!(ui.e.ok(&["show", &first])["state"], "closed");
    assert_eq!(ui.e.ok(&["show", &second])["state"], "claimed");
    assert_eq!(ui.text("spaces/project/name"), "Project");
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-1/name"),
        "[closed] MCP review complete"
    );
    assert_eq!(
        ui.text("spaces/project/tabs/issue-tab-2/name"),
        "Other review"
    );
}
