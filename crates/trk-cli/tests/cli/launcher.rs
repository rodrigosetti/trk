use super::*;

/// Fake tmux speaks the seed's argv protocol, without a server or a terminal.
struct Tmux {
    e: Env,
    bin: PathBuf,
}

impl Tmux {
    fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;

        let e = Env::named();
        e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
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
            config["routes"]["research"]["agent"] = "agents.researcher".into();
        });
        let bin = e.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::create_dir(e.dir.path().join("sessions")).unwrap();
        for (name, script) in [
            ("hc", "#!/bin/sh\nexit 1\n"),
            ("herdr-app", "#!/bin/sh\nexit 1\n"),
            (
                "tmux",
                r#"#!/bin/sh
set -eu
cd "$TRK_TEST_LAUNCHER"
printf '%s\n' "$@" >> trace
case "$1" in
-V)
    [ ! -f unavailable-tmux ] || exit 3
    printf 'tmux fake\n'
    ;;
new-session)
    [ ! -f reject-start ] || exit 8
    shift
    generated=''
    while [ "$#" -gt 0 ]; do
        case "$1" in
            -s) generated="$2"; shift ;;
            -c) printf '%s' "$2" > cwd; shift ;;
            -F) [ "$2" = '#{session_id}' ]; shift ;;
            -d|-P) ;;
            *) printf '%s' "$1" > shell-command ;;
        esac
        shift
    done
    printf '%s' "$generated" > generated
    address='$41'
    [ "$TRK_TEST_START" != stderr-only ] || address="$generated"
    : > "sessions/$address"
    printf '%s' "$address" > address
    printf 'diagnostic-not-an-address\n' >&2
    if [ "$TRK_TEST_START" != stderr-only ]; then
        printf '%s\nignored-second-line\n' "$address"
    fi
    ;;
has-session)
    [ "$2" = -t ]
    if [ -f signal-probe ]; then kill -TERM "$$"; fi
    if [ -f pause-probe ]; then
        : > probing
        for i in 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 19 20; do
            [ ! -f probing ] && break
            sleep 0.1
        done
        [ ! -f probing ] || kill -TERM "$$"
    fi
    [ -f "sessions/$3" ] || exit 4
    ;;
attach-session|switch-client)
    [ "$2" = -t ] && [ -f "sessions/$3" ]
    printf '%s\n%s\n' "$1" "$3" >> attachments
    ;;
send-keys)
    [ "$2" = -t ] && [ -f "sessions/$3" ] && [ "$4" = -l ]
    if [ -f reject-briefing ]; then echo 'fixture send failed' >&2; exit 4; fi
    printf '%s\n%s\n' "$3" "$5" >> messages
    ;;
rename-session)
    [ "$2" = -t ] && [ -f "sessions/$3" ]
    printf '%s\n%s\n' "$3" "$4" >> renames
    ;;
kill-session)
    [ "$2" = -t ]
    rm "sessions/$3"
    printf '%s\n' "$3" >> closes
    ;;
*) exit 9 ;;
esac
"#,
            ),
        ] {
            let path = bin.join(name);
            std::fs::write(&path, script).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { e, bin }
    }

    fn std_cmd(&self) -> StdCommand {
        let path = std::env::join_paths(
            std::iter::once(self.bin.clone())
                .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
        )
        .unwrap();
        let mut cmd = self.e.std_cmd();
        cmd.env("PATH", path)
            .env("TRK_TEST_LAUNCHER", self.e.dir.path())
            .env("TRK_TEST_START", "normal")
            .env_remove("HC_TERMINAL_ID")
            .env_remove("TMUX")
            .env_remove("TMUX_PANE");
        cmd
    }

    fn cmd(&self) -> Command {
        Command::from_std(self.std_cmd())
    }

    fn ok(&self, args: &[&str]) -> Value {
        resume::success(self.cmd(), args)
    }

    fn text(&self, name: &str) -> String {
        let path = self.e.dir.path().join(name);
        if path.exists() {
            std::fs::read_to_string(path).unwrap()
        } else {
            String::new()
        }
    }

    fn use_sent_briefing(&self) {
        self.e.configure(|config| {
            let harness = config["harnesses"]["omp"].as_table_mut().unwrap();
            harness.insert("briefing".into(), "send".into());
            harness.insert("args".into(), toml::Value::Array(vec![]));
        });
    }

    fn launch(&self) -> String {
        let id = self
            .e
            .create(&["Named launcher issue", "--type", "research"]);
        self.ok(&["run", &id, "--harness", "harnesses.omp"]);
        id
    }

    fn launch_with_gate(&self, body: &str) -> (String, String) {
        let id = self
            .e
            .create(&["Named launcher issue", "--type", "research"]);
        let gate = self.e.gate(&id, body);
        self.ok(&["run", &id, "--harness", "harnesses.omp"]);
        (id, gate)
    }

    fn completion_policy(&self) {
        self.e.configure(|config| {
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
    }

    fn pin_to_other_selection(&self) {
        self.e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(["hc"]).unwrap();
        });
    }
}

fn hc_with_output(output: &str) -> Tmux {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["herdr", "hc"]).unwrap();
    });
    std::fs::write(tmux.e.dir.path().join("hc-output"), output).unwrap();
    std::fs::write(
        tmux.bin.join("hc"),
        r#"#!/bin/sh
set -eu
cd "$TRK_TEST_LAUNCHER"
case "$1" in
ls) exit 0 ;;
run)
    [ "$2" = "--json" ] && [ "$3" = "--bg" ] && [ "$4" = "--no-parent" ]
    [ "$5" = "--name" ] && [ "$7" = "--cwd" ]
    [ "$9" = "--" ] && [ "${10}" = "sh" ] && [ "${11}" = "-c" ]
    printf '%s' "$6" > hc-generated
    printf 'run\n' >> hc-starts
    printf '{"address":"stderr-is-not-an-address"}\n' >&2
    cat hc-output
    ;;
attach) printf '%s\n' "$2" >> hc-attachments ;;
send) printf '%s\n%s\n' "$2" "$3" >> hc-messages ;;
*) exit 9 ;;
esac
"#,
    )
    .unwrap();
    tmux
}

#[test]
fn named_tmux_run_binds_only_first_stdout_line_and_pins_send_and_attach() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    let issue = tmux.e.ok(&["show", &id]);
    assert_eq!(issue["claim"]["launcher"], "tmux");
    assert_eq!(issue["claim"]["terminal"], "$41");
    assert_eq!(
        tmux.text("cwd"),
        tmux.e.repo().canonicalize().unwrap().to_str().unwrap()
    );
    assert!(tmux.text("shell-command").contains("TRK_ACTOR"));
    assert_eq!(tmux.text("generated"), format!("trk-{id}"));

    tmux.pin_to_other_selection();
    tmux.ok(&["attach", &id]);
    tmux.ok(&["send", &id, "spaces and 'quotes' stay one argument"]);
    assert_eq!(tmux.text("attachments"), "switch-client\n$41\n");
    assert_eq!(
        tmux.text("messages"),
        "$41\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\nspaces and 'quotes' stay one argument\n[/trk-delivery]\n"
    );
    let mut command = tmux.cmd();
    command.env("TRK_ACTOR", "agent:omp:sender");
    resume::success(command, &["send", &id, "agent instructions"]);
    assert!(tmux.text("messages").ends_with(
        "$41\n[trk-delivery source=trk-send actor=\"agent:omp:sender\"]\nagent instructions\n[/trk-delivery]\n"
    ));
    let mut command = tmux.cmd();
    command.env("TRK_ACTOR", "agent:omp:sender\nspoof");
    resume::success(command, &["send", &id, "still agent text"]);
    assert!(tmux.text("messages").ends_with(
        "$41\n[trk-delivery source=trk-send actor=\"agent:omp:sender\\nspoof\"]\nstill agent text\n[/trk-delivery]\n"
    ));
}

#[test]
fn launcher_operations_use_the_recorded_checkout_even_from_outside_git() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]["tmux"] = toml::Value::try_from(json!({
            "available": ["sh", "-c", "test -d .git"],
            "start": ["sh", "-c", "pwd > launch-cwd; echo address"],
            "exists": ["sh", "-c", "test -f launch-cwd"],
            "focus": ["sh", "-c", "pwd > focus-cwd"],
            "send": ["sh", "-c", "pwd > send-cwd"],
        }))
        .unwrap();
    });
    let id = tmux.e.create(&["Outside Git", "--type", "research"]);
    let outside = |args: &[&str]| {
        let mut command = tmux.cmd();
        command.current_dir(tmux.e.dir.path());
        resume::success(command, args)
    };
    outside(&["run", &id, "--harness", "harnesses.omp"]);
    assert_eq!(outside(&["runs", &id])[0]["terminal_presence"], true);
    outside(&["attach", &id]);
    outside(&["send", &id, "stay in the original checkout"]);
    for file in ["launch-cwd", "focus-cwd", "send-cwd"] {
        let cwd = std::fs::read_to_string(tmux.e.repo().join(file)).unwrap();
        assert_eq!(Path::new(cwd.trim()), tmux.e.repo().canonicalize().unwrap());
    }
    std::fs::rename(tmux.e.repo().join(".git"), tmux.e.repo().join(".old-git")).unwrap();
    assert!(outside(&["runs", &id])[0]["terminal_presence"].is_null());
}

#[test]
fn changed_user_control_route_cannot_probe_send_or_attach_until_restored() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    let claim = tmux.e.ok(&["show", &id])["claim"].clone();
    let run = claim["run_id"].as_str().unwrap();
    let mut probe = toml::Value::try_from([
        "sh",
        "-c",
        "touch \"$TRK_TEST_LAUNCHER/wrong-probe\"; exit 1",
    ])
    .unwrap();
    let mut swap_probe = |config: &mut toml::Table| {
        std::mem::swap(
            &mut config["launcher"]["profiles"]["tmux"]["exists"],
            &mut probe,
        );
    };
    tmux.e.configure(&mut swap_probe);
    let sessions = tmux.ok(&["sessions"]);
    assert!(sessions[0]["terminal_presence"].is_null());
    assert!(
        sessions[0]["recovery"]
            .as_str()
            .unwrap()
            .contains("changed")
    );
    for args in [
        vec!["attach", &id],
        vec!["attach", &id, "--run", run],
        vec!["send", &id, "not delivered"],
    ] {
        let out = tmux.cmd().arg("--json").args(&args).output().unwrap();
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["error"]["code"], "config_invalid", "{response}");
    }
    assert!(!tmux.e.dir.path().join("wrong-probe").exists());
    assert_eq!(tmux.text("messages"), "");
    assert_eq!(tmux.text("attachments"), "");
    assert_eq!(tmux.e.ok(&["show", &id])["claim"], claim);
    tmux.e.configure(swap_probe);
    tmux.ok(&["send", &id, "original route restored"]);
    assert!(tmux.text("messages").contains("original route restored"));
}

#[test]
fn runs_retains_distinct_attempts_across_cli_restarts_and_offline_launchers() {
    let tmux = hc_with_output(r#"{"address":"worker/t147"}"#);
    let id = tmux.launch();
    tmux.e
        .ok(&["wait", &id, "--force", "-r", "replace this attempt"]);
    tmux.e.ok(&["reopen", &id]);
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
    });
    let current = tmux.ok(&["run", &id, "--harness", "harnesses.omp"]);
    let current_id = current["run_id"].as_str().unwrap();
    let stored = tmux.e.ok(&["show", &id, "--with", "runs"]);
    let records = stored["runs"].as_array().unwrap();
    assert_eq!(records.len(), 2);
    assert_ne!(records[0]["id"], records[1]["id"]);

    let live = tmux.ok(&["runs", &id]);
    let rows = live.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let current = rows.iter().find(|row| row["id"] == current_id).unwrap();
    assert_eq!(current["launcher"], "tmux");
    assert_eq!(current["terminal"], "$41");
    assert_eq!(current["terminal_presence"], true);
    assert!(current["harness_ready"].is_null(), "{current}");
    assert_eq!(current["claim_authority"], "claimed");
    let previous = rows.iter().find(|row| row["id"] != current_id).unwrap();
    assert_eq!(previous["launcher"], "hc");
    assert_eq!(previous["terminal"], "worker/t147");
    assert_eq!(previous["claim_authority"], "none");
    assert!(previous["waiting"].is_null(), "{previous}");

    let mut expired = tmux.cmd();
    expired.env("TRK_NOW", "2026-11-21T10:00:00Z");
    let expired = resume::success(expired, &["runs", &id]);
    let current = expired
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == current_id)
        .unwrap();
    assert_eq!(current["terminal_presence"], true);
    assert_eq!(current["claim_authority"], "expired");
    assert!(current["harness_ready"].is_null(), "{current}");

    for executable in ["tmux", "hc"] {
        std::fs::write(tmux.bin.join(executable), "#!/bin/sh\nexit 3\n").unwrap();
    }
    // Each invocation opens the retained database in a fresh CLI process.
    for _ in 0..2 {
        let offline = tmux.ok(&["runs", &id]);
        let rows = offline.as_array().unwrap();
        assert_eq!(rows.len(), records.len());
        for record in records {
            let row = rows.iter().find(|row| row["id"] == record["id"]).unwrap();
            for (key, value) in record.as_object().unwrap() {
                assert_eq!(&row[key], value, "{key}: {row}");
            }
            assert!(row["harness_ready"].is_null(), "{row}");
            assert!(row["delivery"]["inbox"].is_array(), "{row}");
        }
        let current = rows.iter().find(|row| row["id"] == current_id).unwrap();
        assert_eq!(current["terminal_presence"], false);
        assert_eq!(current["claim_authority"], "claimed");
    }
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "runs"]), stored);
}

#[test]
fn explicit_historical_attach_uses_each_runs_launcher_and_shorthand_keeps_current_session() {
    for historical_launcher in ["tmux", "hc"] {
        let tmux = hc_with_output(r#"{"address":"worker/t147"}"#);
        if historical_launcher == "tmux" {
            tmux.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
            });
        }
        let id = tmux.launch();
        let history = tmux.e.ok(&["show", &id, "--with", "runs"]);
        let historical_id = history["runs"][0]["id"].as_str().unwrap();
        tmux.e
            .ok(&["wait", &id, "--force", "-r", "replace this attempt"]);
        tmux.e.ok(&["reopen", &id]);
        if historical_launcher == "tmux" {
            tmux.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["herdr", "hc"]).unwrap();
            });
        } else {
            tmux.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
            });
        }
        let current = tmux.ok(&["run", &id, "--harness", "harnesses.omp"]);
        let current_id = current["run_id"].as_str().unwrap();
        assert_ne!(current_id, historical_id);
        let before = tmux.e.ok(&["show", &id, "--with", "runs"]);

        let attached = tmux.ok(&["attach", &id, "--run", historical_id]);
        assert_eq!(attached["run_id"], historical_id);
        assert_eq!(
            attached["terminal"],
            if historical_launcher == "tmux" {
                "$41"
            } else {
                "worker/t147"
            }
        );
        assert_eq!(tmux.e.ok(&["show", &id, "--with", "runs"]), before);
        let attached = tmux.ok(&["attach", &id]);
        assert_eq!(attached["run_id"], current_id);
        assert_eq!(
            attached["terminal"],
            if historical_launcher == "tmux" {
                "worker/t147"
            } else {
                "$41"
            }
        );

        tmux.e.ok(&[
            "wait",
            &id,
            "--force",
            "-r",
            "inspect current waiting session",
        ]);
        assert_eq!(tmux.ok(&["attach", &id])["run_id"], current_id);
        let runs = tmux.ok(&["runs", &id]);
        for row in runs.as_array().unwrap() {
            assert_eq!(row["claim_authority"], "none");
            assert_eq!(row["waiting"].is_object(), row["id"] == current_id);
        }
        assert_eq!(
            tmux.text("attachments"),
            if historical_launcher == "tmux" {
                "switch-client\n$41\n"
            } else {
                "switch-client\n$41\nswitch-client\n$41\n"
            }
        );
        assert_eq!(
            tmux.text("hc-attachments"),
            if historical_launcher == "hc" {
                "worker/t147\n"
            } else {
                "worker/t147\nworker/t147\n"
            }
        );
    }
}

#[test]
fn explicit_attach_refuses_foreign_and_abbreviated_run_ids_without_falling_back() {
    let tmux = Tmux::new();
    let foreign = tmux.launch();
    let foreign_history = tmux.e.ok(&["show", &foreign, "--with", "runs"]);
    let foreign_run = foreign_history["runs"][0]["id"].as_str().unwrap();
    let id = tmux.launch();
    let before = tmux.e.ok(&["show", &id, "--with", "runs"]);
    let own_run = before["runs"][0]["id"].as_str().unwrap();

    // Both issues have the same fake terminal address; identity must be the run,
    // not an address match or a fallback to the target issue's active session.
    for run_id in [foreign_run, &own_run[..8]] {
        let output = tmux
            .cmd()
            .args(["--json", "attach", &id, "--run", run_id])
            .output()
            .unwrap();
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!output.status.success(), "{response}");
        assert_eq!(response["ok"], false);
    }
    assert_eq!(tmux.text("attachments"), "");
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "runs"]), before);
    assert_eq!(
        tmux.e.ok(&["show", &foreign, "--with", "runs"]),
        foreign_history
    );
}

#[test]
fn named_start_and_send_preserve_placeholders_and_shell_sensitive_issue_content() {
    for delivery in ["arg", "send"] {
        let e = Env::named();
        let mut overlay: toml::Table = toml::from_str(
            r#"
[types.research]
extends = "std.types.research"
[compute]
default = "compute.shell"
[compute.profiles.shell]
harness = "harnesses.shell"
[workflows.fixture]
workspace = "repository_or_session"
deliverable = "notes"
[launcher]
use = ["shell"]
[launcher.profiles.shell]
start = ["sh", "-c", "sh -c \"$1\" || exit; printf '%s' \"$2\" > \"$TRK_TEST_TITLE\"; printf 'test-terminal\\n'", "trk-launch", "{shell_command}", "{title}"]
send = ["sh", "-c", "printf '%s' \"$1\" > \"$TRK_TEST_SENT\"", "trk-send", "{text}"]
send_delay = 0
send_retries = 1
[harnesses.shell]
command = "sh"
briefing = "arg"
args = ["-c", "printf '%s' \"$1\" > \"$TRK_TEST_BRIEFING\"", "trk-harness", "{{ briefing }}"]
tool_policy = { unrestricted = [] }
"#,
        )
        .unwrap();
        overlay["harnesses"]["shell"]["briefing"] = delivery.into();
        if delivery == "send" {
            overlay["harnesses"]["shell"]["args"] =
                toml::Value::try_from(["-c", "exit 0"]).unwrap();
        }
        e.configure(|config| {
            config["bindings"]["landing"]
                .as_table_mut()
                .unwrap()
                .remove("workflows.fixture");
            for (name, value) in overlay {
                config
                    .get_mut(&name)
                    .unwrap()
                    .as_table_mut()
                    .unwrap()
                    .extend(value.as_table().unwrap().clone());
            }
        });
        let title = r#"Don't expand {title} {text} {name} {cwd} {shell_command}'; printf injected > "$TRK_TEST_INJECTED"; #"#;
        let body = "Keep {title} {text} {name} {cwd} {shell_command} verbatim.\n'\"; $(printf injected > \"$TRK_TEST_INJECTED\") `printf literal` 雪";
        let id = e.create(&[
            title,
            "--field",
            &format!("question={body}"),
            "--field",
            "scope=Preserve literal text",
            "--type",
            "research",
        ]);
        let captured = |name: &str| e.dir.path().join(name);
        let mut command = e.cmd();
        command
            .env("TRK_TEST_TITLE", captured("title"))
            .env("TRK_TEST_BRIEFING", captured("briefing"))
            .env("TRK_TEST_SENT", captured("sent"))
            .env("TRK_TEST_INJECTED", captured("injected"));
        let launched = resume::success(command, &["run", &id, "--harness", "harnesses.shell"]);
        assert_eq!(std::fs::read_to_string(captured("title")).unwrap(), title);
        let briefing = std::fs::read_to_string(
            Path::new(launched["session_dir"].as_str().unwrap()).join("briefing.md"),
        )
        .unwrap();
        assert!(briefing.contains(title), "{briefing}");
        assert!(briefing.contains(body), "{briefing}");
        let received = std::fs::read_to_string(captured(if delivery == "arg" {
            "briefing"
        } else {
            "sent"
        }))
        .unwrap();
        if delivery == "arg" {
            assert_eq!(received, briefing);
        } else {
            assert_eq!(
                received,
                format!(
                    "[trk-delivery source=briefing actor=\"human:alice@example.com\"]\n{briefing}\n[/trk-delivery]"
                )
            );
        }
        assert!(!captured("injected").exists());
    }
}

#[test]
fn named_start_empty_stdout_keeps_generated_name_and_ignores_stderr() {
    let tmux = Tmux::new();
    let id = tmux
        .e
        .create(&["Stderr is diagnostic", "--type", "research"]);
    let mut cmd = tmux.cmd();
    cmd.env("TRK_TEST_START", "stderr-only");
    resume::success(cmd, &["run", &id, "--harness", "harnesses.omp"]);
    let issue = tmux.e.ok(&["show", &id]);
    assert_eq!(issue["claim"]["terminal"], tmux.text("generated"));
    assert_ne!(issue["claim"]["terminal"], "diagnostic-not-an-address");
    tmux.ok(&["send", &id, "still addressable"]);
    assert!(
        tmux.text("messages")
            .ends_with("still addressable\n[/trk-delivery]\n")
    );
}

#[test]
fn named_custom_template_uses_project_and_resolved_routing_and_keeps_claim_address() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        let profile = config["launcher"]["profiles"]["tmux"]
            .as_table_mut()
            .unwrap();
        profile.insert("name".into(), "{project}.{agent}.{type}.{id}".into());
        profile.insert("name_max".into(), 64.into());
        profile.insert("name_chars".into(), "a-z0-9_.-".into());
    });
    let id = tmux
        .e
        .create(&["Custom terminal name", "--type", "research"]);
    let mut cmd = tmux.cmd();
    cmd.env("TRK_TEST_START", "stderr-only");
    let launched = resume::success(cmd, &["run", &id, "--harness", "harnesses.omp"]);
    let expected = format!("repo.researcher.research.{id}");
    assert_eq!(tmux.text("generated"), expected);
    assert_eq!(launched["terminal"], expected);
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["terminal"], expected);

    tmux.e.configure(|config| {
        config["launcher"]["profiles"]["tmux"]["name"] = "changed-{id}".into();
    });
    tmux.ok(&["send", &id, "recorded address"]);
    assert_eq!(
        tmux.text("messages"),
        format!(
            "{expected}\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\nrecorded address\n[/trk-delivery]\n"
        )
    );
}

#[test]
fn named_custom_length_and_character_set_apply_before_start() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        let profile = config["launcher"]["profiles"]["tmux"]
            .as_table_mut()
            .unwrap();
        profile.insert("name".into(), "ABC.DEF_0123456789".into());
        profile.insert("name_max".into(), 10.into());
        profile.insert("name_chars".into(), "a-z._".into());
    });
    tmux.launch();
    assert_eq!(tmux.text("generated"), "abc.def_--");
}

#[test]
fn runs_describes_checked_wait_pass_actions_without_color() {
    for (policy, action) in [("close", "closes"), ("wake", "wakes")] {
        let tmux = Tmux::new();
        let (id, gate) = if policy == "close" {
            tmux.completion_policy();
            (tmux.launch(), "local-merged".to_owned())
        } else {
            tmux.launch_with_gate("exit 75")
        };
        tmux.e.wait_named(&id, &gate, &["--on-pass", policy]);
        assert_eq!(tmux.ok(&["sessions"])[0]["waiting"]["on_pass"], policy);
        let out = tmux
            .cmd()
            .args(["--no-color", "--format", "pretty", "sessions"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("WAITING"), "{text}");
        assert!(text.contains(&format!("pass {action}")), "{text}");
        assert!(!text.contains('\u{1b}'), "{text}");
    }
}

#[test]
fn named_tmux_resume_wake_notify_rename_and_gc_keep_the_pinned_profile() {
    let tmux = Tmux::new();
    tmux.completion_policy();
    let (id, gate) = tmux.launch_with_gate("echo named wake evidence; exit 1");
    tmux.pin_to_other_selection();
    tmux.e.ok(&["wait", &id, "--force", "-r", "human decision"]);
    let resumed = tmux.ok(&["resume", &id, "continue with tmux"]);
    assert_eq!(resumed["delivered"], true);
    assert!(
        tmux.text("messages")
            .contains("[trk-delivery source=human-resume actor=\"human:alice@example.com\"]\n")
    );
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["launcher"], "tmux");

    tmux.e.wait_named(&id, &gate, &[]);
    let checked = tmux.ok(&["queue", "run", &id]);
    assert_eq!(checked["results"][0]["result"], "woken");
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["launcher"], "tmux");
    assert!(tmux.text("messages").contains("named wake evidence"));
    assert!(
        tmux.text("messages")
            .contains("[trk-delivery source=gate-wake actor=\"human:alice@example.com\"]\n")
    );

    tmux.e.wait_named(&id, "local-merged", &[]);
    assert_eq!(
        tmux.ok(&["queue", "run", &id])["results"][0]["result"],
        "passed"
    );
    assert!(
        tmux.text("messages").contains(
            "[trk-delivery source=gate-notification actor=\"human:alice@example.com\"]\n"
        )
    );
    assert_eq!(tmux.text("renames"), "$41\n[closed] Named launcher issue\n");
    tmux.ok(&["gc", &id]);
    assert_eq!(tmux.text("closes"), "$41\n");
    assert!(!tmux.e.dir.path().join("sessions/$41").exists());
}

#[test]
fn named_selection_skips_unavailable_profiles_and_missing_probe_is_usable() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["offline", "tmux"]).unwrap();
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .insert(
                "offline".into(),
                toml::Value::try_from(json!({
                    "available": ["sh", "-c", "exit 7"], "start": ["must-not-start"]
                }))
                .unwrap(),
            );
        config["launcher"]["profiles"]["tmux"]
            .as_table_mut()
            .unwrap()
            .remove("available");
    });
    let id = tmux.launch();
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["launcher"], "tmux");
    assert!(!tmux.text("trace").lines().any(|line| line == "-V"));
}

#[test]
fn named_selection_failure_leaves_issue_open_without_a_session() {
    let tmux = Tmux::new();
    std::fs::write(tmux.e.dir.path().join("unavailable-tmux"), "").unwrap();
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .insert(
                "offline".into(),
                toml::Value::try_from(json!({
                    "available": ["sh", "-c", "exit 7"]
                }))
                .unwrap(),
            );
    });
    for selection in ["[\"offline\", \"tmux\"]", "[]"] {
        tmux.e.configure(|config| {
            let value: toml::Table = toml::from_str(&format!("use = {selection}")).unwrap();
            config["launcher"]["use"] = value["use"].clone();
        });
        let id = tmux
            .e
            .create(&["No available launcher", "--type", "research"]);
        let out = tmux
            .cmd()
            .args(["--json", "run", &id, "--harness", "harnesses.omp"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(result["error"]["code"], "config_invalid");
        let issue = tmux.e.ok(&["show", &id]);
        assert_eq!(issue["state"], "open");
        assert!(issue["claim"].is_null());
        assert_eq!(tmux.text("generated"), "");
    }
}

#[test]
fn named_missing_operations_are_skipped_and_do_not_borrow_other_profiles() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["bare"]).unwrap();
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .insert(
            "bare".into(),
            toml::Value::try_from(json!({
                "start": ["tmux", "new-session", "-s", "{name}", "-c", "{cwd}", "{shell_command}"]
            }))
            .unwrap(),
        );
    });
    let id = tmux.launch();
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["launcher"], "bare");
    tmux.ok(&["attach", &id]);
    tmux.ok(&["send", &id, "not delivered"]);
    assert_eq!(tmux.text("attachments"), "");
    assert_eq!(tmux.text("messages"), "");
    // Adding a send operation after launch cannot grant control of this terminal.
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]["bare"]
            .as_table_mut()
            .unwrap()
            .insert("send".into(), toml::Value::try_from(["true"]).unwrap());
    });
    let out = tmux
        .cmd()
        .args(["--json", "send", &id, "not authorized"])
        .output()
        .unwrap();
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["error"]["code"], "config_invalid");
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]["bare"]
            .as_table_mut()
            .unwrap()
            .remove("send");
    });
    tmux.e.ok(&["close", &id, "--force"]);
    tmux.ok(&["gc", &id]);
    assert_eq!(tmux.text("closes"), "");
    assert!(tmux.e.dir.path().join("sessions/$41").exists());
}

#[test]
fn named_exists_nonzero_means_gone_and_prevents_resume() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    tmux.e.ok(&["wait", &id, "--force", "-r", "decision"]);
    std::fs::remove_file(tmux.e.dir.path().join("sessions/$41")).unwrap();
    let out = tmux
        .cmd()
        .args(["--json", "resume", &id, "cannot deliver"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["error"]["code"], "invalid_state");
    assert_eq!(tmux.e.ok(&["show", &id])["state"], "waiting");
    assert_eq!(tmux.text("messages"), "");
}

#[test]
fn resume_replacement_starts_once_and_reuses_the_worktree_for_manual_and_gated_waits() {
    for gated in [false, true] {
        let tmux = Tmux::new();
        tmux.completion_policy();
        let id = tmux.launch();
        let before = tmux.e.ok(&["show", &id, "--with", "runs"]);
        let old_run = &before["runs"][0]["id"];
        let worktree = Path::new(before["claim"]["worktree"].as_str().unwrap());
        let dirty = worktree.join("unfinished.txt");
        tmux.e.ok(&["note", &id, "Existing review evidence."]);
        if gated {
            tmux.e.wait_named(&id, "local-merged", &[]);
        } else {
            tmux.e
                .ok(&["wait", &id, "--force", "-r", "Choose a design"]);
        }
        std::fs::write(&dirty, "uncommitted issue work").unwrap();
        let waiting = tmux.e.ok(&["show", &id]);
        let wait_id = waiting["waiting"]["wait_id"].as_str().unwrap();
        std::fs::remove_file(tmux.e.dir.path().join("sessions/$41")).unwrap();

        let message = "Use option B, preserve {text} and {{ issue }}.\nKeep unfinished work.";
        let args = ["resume", &id, "--start-if-gone", "--message", message];
        let started = tmux.ok(&args);
        assert_eq!(started["outcome"], "replacement_started");
        assert_eq!(started["status"], "started");
        assert_eq!(started["replaced_run"], *old_run);
        assert_ne!(started["run_id"], *old_run);
        assert_ne!(started["actor"], before["claim"]["actor"]);
        assert_eq!(started["worktree"], before["claim"]["worktree"]);
        assert_eq!(
            std::fs::read_to_string(dirty).unwrap(),
            "uncommitted issue work"
        );
        let briefing = std::fs::read_to_string(
            Path::new(started["session_dir"].as_str().unwrap()).join("briefing.md"),
        )
        .unwrap();
        assert!(briefing.contains(message), "{briefing}");
        assert!(tmux.text("shell-command").contains("Use option B"));

        let after = tmux.e.ok(&["show", &id, "--with", "all"]);
        assert_eq!(after["state"], "claimed");
        assert!(after["waiting"].is_null());
        assert_eq!(after["claim"]["run_id"], started["run_id"]);
        assert_eq!(after["runs"].as_array().unwrap().len(), 2);
        let replaced = after["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|run| run["id"] == *old_run)
            .unwrap();
        assert_eq!(replaced["phase"], "ended");
        let events = after["events"].as_array().unwrap();
        assert!(
            events
                .iter()
                .any(|event| event["actor"] == "human:alice@example.com"
                    && event["payload"]["resume"]["wait_id"] == wait_id
                    && event["payload"]["resume"]["message"] == message),
            "{after:#}"
        );
        assert!(
            after["notes"]
                .as_array()
                .unwrap()
                .iter()
                .any(|note| note["body"] == "Existing review evidence.")
        );
        tmux.cmd().args(args).assert().failure();
        assert_eq!(
            tmux.text("trace")
                .lines()
                .filter(|line| *line == "new-session")
                .count(),
            2
        );
        assert_eq!(tmux.text("messages"), "");
    }
}

#[test]
fn create_run_preserves_briefing_warning_in_compact_full_and_json_output() {
    let tmux = Tmux::new();
    tmux.use_sent_briefing();
    std::fs::write(tmux.e.dir.path().join("reject-briefing"), "").unwrap();
    let create = [
        "create",
        "--repo",
        ".",
        "--type",
        "research",
        "Launch with warning",
        "--run",
    ];
    tmux.cmd()
        .args(["--format", "pretty"])
        .args(create)
        .args(["--id", "04kq7"])
        .assert()
        .success()
        .stdout("Created #04kq7 — Launch with warning (agent session started; initial briefing was not delivered).\n");
    let full = tmux
        .cmd()
        .args(["--format", "pretty"])
        .args(create)
        .args(["--id", "04kq8", "--full"])
        .output()
        .unwrap();
    assert!(full.status.success(), "{full:?}");
    let text = String::from_utf8(full.stdout).unwrap();
    assert!(
        text.starts_with("Started researcher (omp) on 04kq8 in terminal $41\n  cwd "),
        "{text}"
    );
    assert!(
        text.ends_with("\n  warning: initial briefing was not delivered\n"),
        "{text}"
    );
    let mut args = create.to_vec();
    args.extend(["--id", "04kq9", "--full"]);
    let data = tmux.ok(&args);
    assert_eq!(data["issue"], "04kq9");
    assert_eq!(data["status"], "started");
    assert_eq!(data["briefing_delivery"], "not_delivered");
    assert_eq!(data["briefing_sent"], false);
    assert!(
        data["warnings"][0]
            .as_str()
            .unwrap()
            .contains("fixture send failed")
    );
}

#[test]
fn resume_receipt_preserves_a_replacement_briefing_warning() {
    let tmux = Tmux::new();
    tmux.use_sent_briefing();
    let id = tmux.launch();
    tmux.e.ok(&["wait", &id, "--force", "-r", "decision"]);
    gone_tmux(&tmux);
    std::fs::write(tmux.e.dir.path().join("reject-briefing"), "").unwrap();
    tmux.cmd()
        .args([
            "--format", "pretty",
            "resume",
            &id,
            "--start-if-gone",
            "--message",
            "Private replacement instructions",
        ])
        .assert()
        .success()
        .stdout(format!(
            "Started replacement for #{id} — Named launcher issue (new session in $41; initial briefing was not delivered).\n"
        ));
    assert_eq!(tmux_start_count(&tmux), 2);
}

fn gone_tmux(tmux: &Tmux) {
    std::fs::remove_file(tmux.e.dir.path().join("sessions/$41")).unwrap();
}

fn tmux_start_count(tmux: &Tmux) -> usize {
    tmux.text("trace")
        .lines()
        .filter(|line| *line == "new-session")
        .count()
}

#[test]
fn queue_replacement_default_preserves_dirty_branch_and_repair_budget() {
    let tmux = Tmux::new();
    tmux.completion_policy();
    tmux.e.configure(|config| {
        config["queue"]
            .as_table_mut()
            .unwrap()
            .remove("start_if_gone");
        config["queue"]["max_wakes"] = 2.into();
    });
    let (id, gate) = tmux.launch_with_gate(
        "if [ -f \"$TRK_REPO/runner-error\" ]; then trap - 0; echo runner-diagnostic >&2; exit 75; fi\n\
         exit 1 # repair evidence",
    );
    let original = tmux.e.ok(&["show", &id]);
    let path = Path::new(original["claim"]["worktree"].as_str().unwrap());
    let unfinished = path.join("unfinished.txt");
    std::fs::write(&unfinished, "uncommitted issue work").unwrap();
    for (count, exit) in [(1, json!(1)), (2, Value::Null)] {
        if count == 2 {
            std::fs::write(tmux.e.repo().join("runner-error"), "").unwrap();
        }
        tmux.e
            .wait_named(&id, &gate, &["--reason", "repair the reported failure"]);
        gone_tmux(&tmux);
        let result = &tmux.ok(&["queue", "run", &id])["results"][0];
        assert_eq!(result["result"], "replaced", "{result}");
        assert_eq!(result["exit"], exit, "{result}");
        assert_eq!(result["wake"]["status"], "replacement_started");
        let issue = tmux.e.ok(&["show", &id, "--with", "runs,claims,notes"]);
        assert_eq!(issue["wake_count"], count);
        assert_eq!(issue["claim"]["on_behalf_of"], "agent:trk:queue");
        assert_eq!(issue["claim"]["worktree"], original["claim"]["worktree"]);
        assert_ne!(issue["claim"]["run_id"], original["claim"]["run_id"]);
        assert_eq!(
            issue["gate_result"]["disposition"]["disposition"],
            "replaced"
        );
        let briefing = tmux.text("shell-command");
        assert!(briefing.contains("queue-gate-replacement"), "{briefing}");
        assert!(briefing.contains("agent:trk:queue"), "{briefing}");
        assert!(
            briefing.contains("repair the reported failure"),
            "{briefing}"
        );
        assert!(briefing.contains(issue["gate_result"]["result_id"].as_str().unwrap()));
        let diagnostic = if count == 1 {
            "repair evidence"
        } else {
            "runner-diagnostic"
        };
        assert!(result["output"].as_str().unwrap().contains(diagnostic));
        assert!(briefing.contains(diagnostic));
        assert_eq!(
            std::fs::read_to_string(&unfinished).unwrap(),
            "uncommitted issue work"
        );
        assert_eq!(tmux.ok(&["queue", "run"])["results"], json!([]));
    }
    tmux.e.wait_named(&id, &gate, &[]);
    gone_tmux(&tmux);
    let result = &tmux.ok(&["queue", "run", &id])["results"][0];
    assert_eq!(result["result"], "failed", "{result}");
    assert_eq!(result["wake"]["status"], "wake_cap_exhausted");
    assert_eq!(tmux_start_count(&tmux), 3);
}

#[test]
fn queue_replacement_timer_preserves_the_success_allowance_across_repair() {
    let tmux = Tmux::new();
    tmux.completion_policy();
    tmux.e
        .configure(|config| config["queue"]["max_wakes"] = 0.into());
    let id = tmux.launch();
    let timer = [
        "--param",
        "after=\"1m\"",
        "--reason",
        "inspect deferred work",
    ];
    tmux.e.wait_named(&id, "timer", &timer);
    gone_tmux(&tmux);
    let preview = &tmux.ok(&["queue", "run", &id, "--dry-run"])["results"][0];
    assert_eq!(preview["result"], "would_run", "{preview}");
    let early = &tmux.ok(&["queue", "run", &id])["results"][0];
    assert_eq!(early["result"], "retry", "{early}");
    assert_eq!(tmux_start_count(&tmux), 1);
    let mut due = tmux.cmd();
    due.env("TRK_NOW", "2026-11-20T10:02:00Z");
    let result = &resume::success(due, &["queue", "run", &id])["results"][0];
    assert_eq!(result["result"], "pass_replaced", "{result}");
    assert_eq!(result["state"], "claimed");
    assert!(tmux.text("shell-command").contains("inspect deferred work"));
    assert!(
        tmux.text("shell-command")
            .contains("Gate observation: satisfied")
    );
    let issue = tmux.e.ok(&["show", &id]);
    assert!(issue.get("wake_count").is_none(), "{issue}");
    let actor = issue["claim"]["actor"].as_str().unwrap();
    let rejected = tmux
        .cmd()
        .env("TRK_ACTOR", actor)
        .args([
            "--json", "wait", &id, "--gate", "timer", "--param", timer[1], "--reason", "repeat",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stdout).contains("already woke"));

    tmux.e
        .configure(|config| config["queue"]["max_wakes"] = 1.into());
    tmux.e.wait_named(&id, "local-merged", &[]);
    // This completion gate requests repair when the accepted checkout gets dirty.
    let worktree = Path::new(issue["claim"]["worktree"].as_str().unwrap());
    std::fs::write(worktree.join("not-accepted"), "pending").unwrap();
    gone_tmux(&tmux);
    let result = &tmux.ok(&["queue", "run", &id])["results"][0];
    assert_eq!(result["result"], "replaced", "{result}");
    let repaired = tmux.e.ok(&["show", &id]);
    let rejected = tmux
        .cmd()
        .env("TRK_ACTOR", repaired["claim"]["actor"].as_str().unwrap())
        .args([
            "--json", "wait", &id, "--gate", "timer", "--param", timer[1], "--reason", "repeat",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stdout).contains("already woke"));
    assert_eq!(tmux_start_count(&tmux), 3);
}

#[test]
fn queue_replacement_respects_wake_eligibility_and_opt_out() {
    for (mode, status, outcome) in [
        ("disabled", "gone_terminal", "failed"),
        ("zero", "wake_cap_exhausted", "failed"),
        ("live", "delivered", "woken"),
        ("unknown", "liveness_unknown", "failed"),
        ("no-send", "launcher_unavailable", "failed"),
        ("send-error", "delivery_failed", "failed"),
        ("blocked", "replacement_failed", "failed"),
    ] {
        let tmux = Tmux::new();
        if mode == "send-error" {
            tmux.e.configure(|config| {
                config["launcher"]["profiles"]["tmux"]["send"][0] = "missing-send-program".into();
            });
        }
        let (id, gate) = tmux.launch_with_gate("exit 1");
        tmux.e.wait_named(&id, &gate, &[]);
        if !matches!(mode, "live" | "send-error") {
            gone_tmux(&tmux);
        }
        match mode {
            "disabled" => tmux
                .e
                .configure(|config| config["queue"]["start_if_gone"] = false.into()),
            "zero" => tmux
                .e
                .configure(|config| config["queue"]["max_wakes"] = 0.into()),
            "unknown" => std::fs::write(tmux.e.dir.path().join("signal-probe"), "").unwrap(),
            "no-send" => tmux.e.configure(|config| {
                config["launcher"]["profiles"]["tmux"]
                    .as_table_mut()
                    .unwrap()
                    .remove("send");
            }),
            "blocked" => {
                let blocker = tmux.e.create(&["New prerequisite"]);
                tmux.e.ok(&["dep", "add", &blocker, "--blocks", &id]);
            }
            _ => {}
        }
        let result = &tmux.ok(&["queue", "run", &id])["results"][0];
        assert_eq!(result["result"], outcome, "{mode}: {result}");
        assert_eq!(result["wake"]["status"], status, "{mode}: {result}");
        if mode == "blocked" {
            assert!(
                result["wake"]["detail"]
                    .as_str()
                    .unwrap()
                    .contains("blocked by")
            );
        }
        assert_eq!(tmux_start_count(&tmux), 1, "{mode}");
    }
}

#[test]
fn queue_replacement_does_not_retry_an_uncertain_start() {
    let tmux = Tmux::new();
    let (id, gate) = tmux.launch_with_gate("exit 1");
    tmux.e.wait_named(&id, &gate, &[]);
    gone_tmux(&tmux);
    std::fs::write(tmux.e.dir.path().join("reject-start"), "").unwrap();
    let result = &tmux.ok(&["queue", "run", &id])["results"][0];
    assert_eq!(result["result"], "replacement_failed", "{result}");
    assert_eq!(result["state"], "claimed");
    let shown = tmux.e.ok(&["show", &id, "--with", "runs,claims,notes"]);
    assert_eq!(
        shown["gate_result"]["disposition"]["disposition"],
        "replacement_failed"
    );
    assert!(
        result["wake"]["next_action"]
            .as_str()
            .unwrap()
            .contains("ownership is uncertain")
    );
    assert_eq!(tmux.ok(&["queue", "run"])["results"], json!([]));
    tmux.cmd().args(["run", &id]).assert().failure();
    assert_eq!(tmux_start_count(&tmux), 2);
}

#[test]
fn queue_replacement_serializes_attempts_and_leaves_newer_state_untouched() {
    for stale in [false, true] {
        let tmux = Tmux::new();
        let (id, gate) = tmux.launch_with_gate("exit 1");
        tmux.e.wait_named(&id, &gate, &[]);
        gone_tmux(&tmux);
        let probe = tmux.e.dir.path().join("probing");
        std::fs::write(tmux.e.dir.path().join("pause-probe"), "").unwrap();
        let mut first = tmux.std_cmd();
        let first = first
            .args(["--json", "queue", "run", &id])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        for _ in 0..200 {
            if probe.exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(probe.exists(), "original probe did not start");
        if stale {
            tmux.e.ok(&["reopen", &id]);
        }
        assert_eq!(tmux.ok(&["queue", "run"])["busy"], true);
        std::fs::remove_file(probe).unwrap();
        let out = first.wait_with_output().unwrap();
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            result["data"]["results"][0]["result"],
            if stale { "skipped" } else { "replaced" },
            "{result}"
        );
        assert_eq!(tmux_start_count(&tmux), if stale { 1 } else { 2 });
    }
}

#[test]
fn queue_replacement_needs_a_completion_wake_and_never_runs_manual_waits() {
    for (policy, expected) in [
        ("wake", "pass_replaced"),
        ("close", "passed"),
        ("manual", ""),
    ] {
        let tmux = Tmux::new();
        tmux.completion_policy();
        let id = tmux.launch();
        if policy == "manual" {
            tmux.e.ok(&["wait", &id, "--force", "-r", "human decision"]);
        } else {
            tmux.e
                .wait_named(&id, "local-merged", &["--on-pass", policy]);
        }
        gone_tmux(&tmux);
        let result = tmux.ok(&["queue", "run", "--no-gc"]);
        if policy == "manual" {
            assert_eq!(result["results"], json!([]));
            assert_eq!(tmux.e.ok(&["show", &id])["state"], "waiting");
        } else {
            assert_eq!(result["results"][0]["result"], expected, "{result}");
        }
        assert_eq!(
            tmux_start_count(&tmux),
            if policy == "wake" { 2 } else { 1 }
        );
    }
}

fn replacement_pool() -> Tmux {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config.insert(
            "workers".into(),
            toml::Value::try_from(json!({
                "pool": {"query": "type=research", "slots": 1}
            }))
            .unwrap(),
        );
        let profiles = config["launcher"]["profiles"].as_table_mut().unwrap();
        profiles.insert("preferred".into(), profiles["tmux"].clone());
        config["launcher"]["use"] = toml::Value::try_from(["tmux", "preferred"]).unwrap();
    });
    tmux
}

#[test]
fn worker_replacement_refuses_removed_or_changed_profile_without_fallback() {
    let tmux = replacement_pool();
    let id = tmux.e.create(&["Worker waits", "--type", "research"]);
    tmux.ok(&["worker", "tick", "pool"]);
    tmux.e.ok(&["wait", &id, "--force", "-r", "Human decision"]);
    gone_tmux(&tmux);
    let before = tmux_start_count(&tmux);
    let refused = || {
        tmux.cmd()
            .args(["--json", "resume", &id, "--start-if-gone", "Continue"])
            .assert()
            .failure();
        assert_eq!(tmux_start_count(&tmux), before);
        assert_eq!(tmux.e.ok(&["show", &id])["state"], "waiting");
    };
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["preferred"]).unwrap();
    });
    refused();
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["tmux", "preferred"]).unwrap();
        config["launcher"]["profiles"]["tmux"]["available"] =
            toml::Value::try_from(["sh", "-c", "touch \"$TRK_TEST_LAUNCHER/wrong-probe\""])
                .unwrap();
    });
    refused();
    assert!(!tmux.e.dir.path().join("wrong-probe").exists());
}

#[test]
fn queue_replacement_preserves_worker_ownership_and_respects_capacity() {
    for mode in ["immediate", "deferred", "human"] {
        let tmux = replacement_pool();
        let id = tmux.e.create(&["Worker waits", "--type", "research"]);
        let gate = tmux.e.gate(&id, "exit 1");
        tmux.ok(&["worker", "tick", "pool"]);
        if mode == "human" {
            tmux.e.ok(&["wait", &id, "--force", "-r", "Human decision"]);
        } else {
            tmux.e.wait_named(&id, &gate, &[]);
        }
        let other = (mode != "immediate").then(|| {
            let other = tmux.e.create(&["Other session", "--type", "research"]);
            // Use the generated name rather than the fixture's default $41
            // so removing the first terminal does not also remove the second.
            let mut command = tmux.cmd();
            command
                .env("TRK_TEST_START", "stderr-only")
                .env("TRK_NOW", jiff::Timestamp::now().to_string());
            let tick = resume::success(command, &["worker", "tick", "pool"]);
            assert_eq!(tick["results"][0]["issue"], other);
            assert_eq!(tick["results"][0]["status"], "started");
            other
        });
        let before = tmux_start_count(&tmux);
        gone_tmux(&tmux);
        if mode == "human" {
            let result = tmux.ok(&["resume", &id, "--start-if-gone", "Continue with option B"]);
            assert_eq!(result["outcome"], "queued", "{result}");
            assert_eq!(result["delivered"], false);
        } else {
            let result = &tmux.ok(&["queue", "run", &id])["results"][0];
            if other.is_some() {
                assert_eq!(result["result"], "deferred", "{result}");
                assert_eq!(result["wake"]["status"], "deferred");
            } else {
                assert_eq!(result["result"], "replaced", "{result}");
            }
        }
        if let Some(other) = other {
            let issue = tmux.e.ok(&["show", &id, "--with", "runs"]);
            assert_eq!(issue["state"], "waiting");
            assert!(issue["claim"].is_null());
            assert_eq!(issue["runs"].as_array().unwrap().len(), 1);
            assert_eq!(tmux_start_count(&tmux), before);
            // A different usable first choice must not redirect or prevent
            // either kind of queued worker replacement.
            tmux.ok(&["server", "stop"]);
            tmux.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["preferred", "tmux"]).unwrap();
            });
            tmux.ok(&["server", "start"]);
            let pool = tmux.ok(&["worker", "status", "pool"]);
            assert_eq!(pool["resumptions"], json!([id]));
            assert_eq!(pool["occupied"], 1);
            tmux.ok(&["close", &other, "--force"]);
            check_wait_until("worker replacement after capacity returns", || {
                tmux.ok(&["show", &id, "--with", "runs"])["runs"][1]["phase"] == "started"
            });
        }
        let issue = tmux.e.ok(&["show", &id, "--with", "runs"]);
        let runs = issue["runs"].as_array().unwrap();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0]["phase"], "ended");
        assert_eq!(runs[1]["worker"], "pool");
        assert_eq!(runs[1]["launcher"], "tmux");
        assert_eq!(runs[1]["id"], issue["claim"]["run_id"]);
        if mode == "human" {
            assert!(
                tmux.text("shell-command")
                    .contains("Continue with option B")
            );
            assert!(issue.get("wake_count").is_none());
        } else {
            assert_eq!(issue["wake_count"], 1);
        }
        assert_eq!(tmux_start_count(&tmux), before + 1);
    }
}

#[test]
fn resume_replacement_refuses_unknown_liveness_and_blockers() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    tmux.e.ok(&["wait", &id, "--force", "-r", "decision"]);
    std::fs::remove_file(tmux.e.dir.path().join("sessions/$41")).unwrap();
    let signal = tmux.e.dir.path().join("signal-probe");
    std::fs::write(&signal, "").unwrap();
    let before = tmux.e.ok(&["show", &id, "--with", "all"]);
    tmux.cmd()
        .args(["--json", "resume", &id, "--start-if-gone", "Continue"])
        .assert()
        .code(4);
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "all"]), before);
    std::fs::remove_file(signal).unwrap();
    let mut probe = toml::Value::try_from(["missing-resume-probe"]).unwrap();
    let mut swap_probe = |config: &mut toml::Table| {
        std::mem::swap(
            &mut config["launcher"]["profiles"]["tmux"]["exists"],
            &mut probe,
        );
    };
    tmux.e.configure(&mut swap_probe);
    let out = tmux
        .cmd()
        .args(["--json", "resume", &id, "--start-if-gone", "Continue"])
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(error["error"]["code"], "config_invalid", "{error}");
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "all"]), before);
    tmux.e.configure(swap_probe);

    let blocker = tmux.e.create(&["Unfinished prerequisite"]);
    tmux.e.ok(&["dep", "add", &blocker, "--blocks", &id]);
    let before = tmux.e.ok(&["show", &id, "--with", "all"]);
    let result = tmux
        .cmd()
        .args(["--json", "resume", &id, "--start-if-gone", "Continue"])
        .output()
        .unwrap();
    let error: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(!result.status.success());
    assert_eq!(error["error"]["code"], "blocked");
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "all"]), before);
    assert_eq!(
        tmux.text("trace")
            .lines()
            .filter(|line| *line == "new-session")
            .count(),
        1
    );
}

#[test]
fn resume_replacement_rechecks_wait_identity_after_absence_probe() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    tmux.e
        .ok(&["wait", &id, "--force", "-r", "Original decision"]);
    let original = tmux.e.ok(&["show", &id]);
    let old_wait = original["waiting"]["wait_id"].as_str().unwrap();
    let root = tmux.e.dir.path();
    std::fs::remove_file(root.join("sessions/$41")).unwrap();
    std::fs::write(root.join("pause-probe"), "").unwrap();

    let running = tmux
        .std_cmd()
        .args([
            "--json",
            "resume",
            &id,
            "--start-if-gone",
            "Obsolete instructions",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !root.join("probing").exists() {
        assert!(std::time::Instant::now() < deadline, "resume did not probe");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    tmux.cmd()
        .args([
            "--json",
            "resume",
            &id,
            "--start-if-gone",
            "Concurrent resume",
        ])
        .assert()
        .code(4);
    tmux.e.ok(&["wait", &id, "--force", "-r", "New decision"]);
    std::fs::remove_file(root.join("probing")).unwrap();
    let result = running.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(4));
    assert!(String::from_utf8_lossy(&result.stdout).contains("waiting session changed"));
    let after = tmux.e.ok(&["show", &id, "--with", "all"]);
    assert_eq!(after["waiting"]["pending_work"], "New decision");
    assert_ne!(after["waiting"]["wait_id"], old_wait);
    tmux.cmd()
        .args([
            "--json",
            "resume",
            &id,
            "--start-if-gone",
            "--expect-wait-id",
            old_wait,
            "Stale dashboard",
        ])
        .assert()
        .code(4);
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "all"]), after);
    assert_eq!(
        tmux.text("trace")
            .lines()
            .filter(|line| *line == "new-session")
            .count(),
        1
    );
}

#[test]
fn resume_replacement_keeps_wait_on_preflight_failure_and_claim_on_uncertain_start() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    tmux.e.ok(&["wait", &id, "--force", "-r", "decision"]);
    let root = tmux.e.dir.path();
    std::fs::remove_file(root.join("sessions/$41")).unwrap();
    let before = tmux.e.ok(&["show", &id, "--with", "all"]);
    let args = [
        "--json",
        "resume",
        &id,
        "--start-if-gone",
        "Keep this decision",
    ];
    tmux.pin_to_other_selection();
    tmux.cmd().args(args).assert().failure();
    assert_eq!(tmux.e.ok(&["show", &id, "--with", "all"]), before);
    tmux.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
    });
    std::fs::write(root.join("reject-start"), "").unwrap();
    let result = tmux.cmd().args(args).output().unwrap();
    let error: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert!(!result.status.success());
    assert!(
        error["error"]["hint"]
            .as_str()
            .unwrap()
            .contains("launch ownership is uncertain")
    );
    let after = tmux.e.ok(&["show", &id, "--with", "all"]);
    assert_eq!(after["state"], "claimed");
    assert_ne!(after["claim"]["run_id"], before["runs"][0]["id"]);
    assert!(after["notes"].as_array().unwrap().iter().any(|note| {
        note["body"]
            .as_str()
            .unwrap()
            .contains("Keep this decision")
    }));
    tmux.cmd().args(args).assert().code(4);
    assert_eq!(
        tmux.text("trace")
            .lines()
            .filter(|line| *line == "new-session")
            .count(),
        2
    );
}

#[test]
fn named_seed_selects_hc_when_herdr_is_unavailable() {
    for (output, address) in [
        (r#"{"address":"t147","agent":"sh","state":"live"}"#, "t147"),
        (
            "{\n  \"address\": \"worker/t147\",\n  \"agent\": \"sh\"\n}\n",
            "worker/t147",
        ),
    ] {
        let tmux = hc_with_output(output);
        let id = tmux.launch();
        let issue = tmux.e.ok(&["show", &id]);
        assert_eq!(issue["claim"]["launcher"], "hc");
        assert_eq!(issue["claim"]["terminal"], address);
        assert_eq!(tmux.text("hc-starts"), "run\n");
        assert_eq!(tmux.text("hc-generated"), format!("trk-{id}"));
        assert_eq!(tmux.text("generated"), "");

        tmux.e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(["tmux"]).unwrap();
        });
        tmux.ok(&["attach", &id]);
        tmux.ok(&["send", &id, "continue"]);
        assert_eq!(tmux.text("hc-attachments"), format!("{address}\n"));
        assert_eq!(
            tmux.text("hc-messages"),
            format!(
                "{address}\n[trk-delivery source=trk-send actor=\"human:alice@example.com\"]\ncontinue\n[/trk-delivery]\n"
            )
        );
    }
}

#[test]
fn named_hc_invalid_json_address_retains_claim_without_relaunching() {
    for output in [
        "",
        "{",
        "{}",
        r#"{"address":null}"#,
        r#"{"address":42}"#,
        r#"{"address":""}"#,
        r#"{"address":"  "}"#,
    ] {
        let tmux = hc_with_output(output);
        let id = tmux
            .e
            .create(&["Unconfirmed hc launch", "--type", "research"]);
        let out = tmux
            .cmd()
            .args(["--json", "run", &id, "--harness", "harnesses.omp"])
            .output()
            .unwrap();
        assert!(!out.status.success());
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["error"]["code"], "internal");
        let issue = tmux.e.ok(&["show", &id]);
        assert_eq!(issue["state"], "claimed");
        assert_eq!(issue["claim"]["terminal"], format!("trk-{id}"));
        assert_eq!(tmux.text("hc-messages"), "");
        assert!(
            !tmux
                .cmd()
                .args(["run", &id, "--harness", "harnesses.omp"])
                .output()
                .unwrap()
                .status
                .success()
        );
        assert_eq!(tmux.text("hc-starts"), "run\n");
    }
}

#[test]
fn named_attach_falls_back_to_attach_when_focus_is_missing() {
    let tmux = Tmux::new();
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]["tmux"]
            .as_table_mut()
            .unwrap()
            .remove("focus");
    });
    let id = tmux.launch();
    tmux.ok(&["attach", &id]);
    assert_eq!(tmux.text("attachments"), "attach-session\n$41\n");
}

#[test]
fn unnamed_claims_remain_visible_without_controlling_or_reaping_the_terminal() {
    for launcher in [None, Some("")] {
        let tmux = Tmux::new();
        let (id, gate) = tmux.launch_with_gate("exit 1");
        // A pre-profile claim, with an address that still exists today.
        let store = trk_core::Store::open(
            &tmux.e.trk_dir().join("trk.db"),
            trk_core::StoreOpts::default(),
        )
        .unwrap();
        store
            .conn()
            .execute(
                "UPDATE claim SET launcher = ?1 WHERE issue_id = ?2",
                (launcher, id.as_str()),
            )
            .unwrap();
        store
            .conn()
            .execute(
                "UPDATE run SET launcher = ?1 WHERE issue_id = ?2",
                (launcher, id.as_str()),
            )
            .unwrap();
        tmux.pin_to_other_selection();
        let claimed = tmux.e.ok(&["show", &id]);
        let rejected = tmux
            .cmd()
            .env("TRK_ACTOR", claimed["claim"]["actor"].as_str().unwrap())
            .args(["--json", "wait", &id, "--gate", &gate, "-r", "cannot route"])
            .output()
            .unwrap();
        assert!(!rejected.status.success());
        let response: Value = serde_json::from_slice(&rejected.stdout).unwrap();
        assert_eq!(response["error"]["code"], "invalid_field", "{response}");
        assert_eq!(tmux.e.ok(&["show", &id])["claim"], claimed["claim"]);

        for waiting in [false, true] {
            if waiting {
                tmux.e
                    .ok(&["wait", &id, "--force", "-r", "Historical human decision"]);
            }
            let snapshot = tmux.ok(&["dashboard"]);
            let issue = snapshot["issues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|issue| issue["id"] == id)
                .unwrap();
            assert!(issue["session"]["alive"].is_null(), "{issue}");
            assert_eq!(issue["session"]["terminal"], "$41");
            assert_eq!(issue["session"]["active"], !waiting);
            let runs = tmux.ok(&["sessions"]);
            assert_eq!(runs[0]["issue"], id);
            assert!(runs[0]["session_alive"].is_null(), "{runs}");
            assert_eq!(tmux.ok(&["reap"]), json!([]));

            let mut operations = vec![
                vec!["attach", id.as_str()],
                vec!["send", id.as_str(), "do not deliver"],
            ];
            if waiting {
                operations.push(vec!["resume", id.as_str(), "do not restore"]);
            }
            for args in operations {
                let out = tmux.cmd().arg("--json").args(&args).output().unwrap();
                assert!(!out.status.success(), "{args:?}");
                let response: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(response["error"]["code"], "invalid_state", "{response}");
            }
            assert_eq!(
                tmux.e.ok(&["show", &id])["state"],
                if waiting { "waiting" } else { "claimed" }
            );
        }

        assert_eq!(tmux.ok(&["queue", "run"])["results"], json!([]));
        assert_eq!(tmux.e.ok(&["show", &id])["state"], "waiting");
        tmux.e.ok(&["close", &id]);
        let gc = tmux.ok(&["gc", &id]);
        assert!(gc.get("errors").is_none(), "{gc}");
        assert_eq!(gc["issues"][0]["session"]["status"], "skipped", "{gc}");
        assert!(tmux.e.dir.path().join("sessions/$41").exists());
        for operation in ["attachments", "messages", "renames", "closes"] {
            assert_eq!(tmux.text(operation), "", "{operation}");
        }
        let claims = tmux.e.ok(&["show", &id, "--with", "claims"]);
        assert_eq!(claims["claims"][0]["launcher"], json!(launcher));
    }
}

#[test]
fn removed_recorded_profile_keeps_run_diagnostics_visible_without_control() {
    let tmux = Tmux::new();
    let id = tmux.launch();
    tmux.e.configure(|config| {
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .remove("tmux");
        config["launcher"]["use"] = toml::Value::try_from(["hc"]).unwrap();
    });
    let sessions = tmux.ok(&["sessions"]);
    assert!(sessions[0]["terminal_presence"].is_null());
    assert_eq!(sessions[0]["diagnostics"]["launcher"], "tmux");
    assert!(
        sessions[0]["recovery"]
            .as_str()
            .unwrap()
            .contains("Restore the recorded launcher")
    );
    let snapshot = tmux.ok(&["dashboard"]);
    let issue = snapshot["issues"]
        .as_array()
        .unwrap()
        .iter()
        .find(|issue| issue["id"] == id)
        .unwrap();
    assert!(issue["session"]["alive"].is_null());
    assert_eq!(issue["session"]["diagnostics"], sessions[0]["diagnostics"]);
    let out = tmux.cmd().args(["--json", "attach", &id]).output().unwrap();
    assert!(!out.status.success());
    let response: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(response["error"]["code"], "config_invalid");
    assert_eq!(tmux.e.ok(&["show", &id])["claim"]["launcher"], "tmux");
}

/// An isolated PATH makes both Rex installation states independent of the host.
fn legacy_profile(profile: &str, rex_installed: bool) -> Tmux {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let fixture = match profile {
        "tmux" => Tmux::new(),
        "hc" => {
            let fixture = hc_with_output(r#"{"address":"worker/t147"}"#);
            fixture.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["hc"]).unwrap();
            });
            fixture
        }
        _ => unreachable!(),
    };
    for name in ["sh", "env", "cat", "rm", "git"] {
        let executable = std::env::split_paths(&std::env::var_os("PATH").unwrap())
            .map(|directory| directory.join(name))
            .find(|path| path.is_file())
            .unwrap_or_else(|| panic!("test prerequisite {name} is missing"));
        symlink(executable, fixture.bin.join(name)).unwrap();
    }
    if rex_installed {
        let executable = fixture.bin.join("rex");
        std::fs::write(
            &executable,
            "#!/bin/sh\nprintf '%s\\n' \"$@\" >> \"$TRK_TEST_LAUNCHER/rex-calls\"\n[ \"$1\" = --version ] || exit 91\nprintf 'rex 1.0.1\\n'\n",
        )
        .unwrap();
        std::fs::set_permissions(executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    fixture.e.configure(|config| {
        config.insert(
            "workers".into(),
            toml::Value::try_from(json!({
                "legacy": {"query": "type=research", "slots": 1}
            }))
            .unwrap(),
        );
    });
    fixture
}

fn compatibility_profile(profile: &str, rex_installed: bool) -> Tmux {
    let fixture = legacy_profile(profile, rex_installed);
    fixture.e.configure(|config| {
        config["compute"] = toml::Value::try_from(json!({
            "default": "compute.local",
            "profiles": {"local": {"harness": "harnesses.local"}}
        }))
        .unwrap();
        config["harnesses"].as_table_mut().unwrap().insert(
            "local".into(),
            toml::Value::try_from(json!({
                "command": "sh", "args": [], "tool_policy": {"unrestricted": []},
                "briefing": "send"
            }))
            .unwrap(),
        );
        config["launcher"]["profiles"]
            .as_table_mut()
            .unwrap()
            .insert(
                "rex".into(),
                toml::Value::try_from(json!({
                    "driver": "rex", "server": "unix:///fixture/rex.sock"
                }))
                .unwrap(),
            );
    });
    fixture
}

fn legacy_command(fixture: &Tmux) -> Command {
    let mut command = fixture.cmd();
    command.env("PATH", &fixture.bin);
    command
}

fn assert_legacy_claim(fixture: &Tmux, id: &str, profile: &str) {
    let issue = fixture.e.ok(&["show", id, "--with", "runs"]);
    assert_eq!(issue["state"], "claimed", "{issue}");
    assert_eq!(issue["claim"]["launcher"], profile, "{issue}");
    let address = if profile == "tmux" {
        "$41"
    } else {
        "worker/t147"
    };
    assert_eq!(issue["claim"]["terminal"], address, "{issue}");
    let runs = issue["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1, "{issue}");
    assert_eq!(runs[0]["launcher"], profile);
    assert_eq!(runs[0]["terminal"], address);
    assert_eq!(fixture.text("rex-calls"), "");
}

#[test]
fn explicit_legacy_profiles_start_single_and_batch_with_or_without_rex() {
    for profile in ["tmux", "hc"] {
        for rex_installed in [false, true] {
            for batch in [false, true] {
                let fixture = compatibility_profile(profile, rex_installed);
                let first = fixture
                    .e
                    .create(&["First legacy run", "--type", "research"]);
                let second = fixture
                    .e
                    .create(&["Second legacy run", "--type", "research"]);
                if batch {
                    let result =
                        resume::success(legacy_command(&fixture), &["run", "--limit", "2"]);
                    let rows = result["results"].as_array().unwrap();
                    assert_eq!(rows.len(), 2, "{result}");
                    for row in rows {
                        assert_eq!(row["status"], "started", "{result}");
                    }
                    assert_legacy_claim(&fixture, &second, profile);
                } else {
                    resume::success(legacy_command(&fixture), &["run", &first]);
                    assert!(fixture.e.ok(&["show", &second])["claim"].is_null());
                }
                assert_legacy_claim(&fixture, &first, profile);
            }
        }
    }
}

#[test]
fn explicit_legacy_workers_free_capacity_and_keep_pinned_routes_when_defaults_change() {
    for profile in ["tmux", "hc"] {
        for rex_installed in [false, true] {
            let fixture = compatibility_profile(profile, rex_installed);
            let id = fixture.e.create(&["Legacy worker", "--type", "research"]);
            let tick = resume::success(legacy_command(&fixture), &["worker", "tick", "legacy"]);
            assert_eq!(tick["results"][0]["status"], "started", "{tick}");
            assert_eq!(tick["occupied_after"], 1, "{tick}");
            assert_legacy_claim(&fixture, &id, profile);
            let before = fixture.e.ok(&["show", &id])["claim"].clone();
            fixture.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::try_from(["rex"]).unwrap();
            });
            fixture
                .e
                .ok(&["wait", &id, "--force", "-r", "human decision"]);
            let queued = fixture.e.create(&["Eligible next", "--type", "research"]);
            let tick = resume::success(
                legacy_command(&fixture),
                &["worker", "tick", "legacy", "--dry-run"],
            );
            assert_eq!(tick["occupied"], 0, "{tick}");
            assert_eq!(tick["attempts"][0]["occupies_slot"], false);
            assert_eq!(tick["results"][0]["issue"], queued);
            assert_eq!(tick["results"][0]["status"], "preview");
            assert!(fixture.e.ok(&["show", &queued])["claim"].is_null());
            let waiting = resume::success(legacy_command(&fixture), &["runs", &id]);
            assert_eq!(waiting[0]["launcher"], profile);
            assert_eq!(waiting[0]["terminal"], before["terminal"]);
            resume::success(legacy_command(&fixture), &["attach", &id]);
            resume::success(
                legacy_command(&fixture),
                &["send", &id, "pinned legacy route"],
            );
            let (attachments, messages) = if profile == "tmux" {
                ("attachments", "messages")
            } else {
                ("hc-attachments", "hc-messages")
            };
            assert!(
                fixture
                    .text(attachments)
                    .contains(before["terminal"].as_str().unwrap())
            );
            assert!(fixture.text(messages).contains("pinned legacy route"));
            assert_eq!(fixture.text("rex-calls"), "");
        }
    }
}

#[test]
fn unavailable_explicit_legacy_profiles_do_not_strand_batch_or_worker_admission() {
    for profile in ["tmux", "hc"] {
        for rex_installed in [false, true] {
            for entry in ["single", "batch", "worker"] {
                let fixture = compatibility_profile(profile, rex_installed);
                let executable = fixture.bin.join(profile);
                let script = std::fs::read(&executable).unwrap();
                std::fs::write(&executable, "#!/bin/sh\nexit 3\n").unwrap();
                let id = fixture
                    .e
                    .create(&["Unadmitted legacy run", "--type", "research"]);
                let args = match entry {
                    "worker" => vec!["worker", "tick", "legacy"],
                    "batch" => vec!["run", "--limit", "2"],
                    _ => vec!["run", &id],
                };
                let output = legacy_command(&fixture)
                    .arg("--json")
                    .args(&args)
                    .output()
                    .unwrap();
                assert!(!output.status.success(), "{output:?}");
                let issue = fixture.e.ok(&["show", &id, "--with", "runs"]);
                assert_eq!(issue["state"], "open", "{issue}");
                assert!(issue["claim"].is_null(), "{issue}");
                assert!(issue["runs"].as_array().unwrap().is_empty(), "{issue}");
                assert_eq!(fixture.text("rex-calls"), "");
                std::fs::write(executable, script).unwrap();
                let retried = resume::success(legacy_command(&fixture), &args);
                if entry != "single" {
                    assert_eq!(retried["results"][0]["status"], "started", "{retried}");
                }
                if entry == "worker" {
                    assert_eq!(retried["occupied"], 0, "{retried}");
                    assert_eq!(retried["occupied_after"], 1, "{retried}");
                }
                assert_legacy_claim(&fixture, &id, profile);
            }
        }
    }
}

#[test]
fn foreground_and_prepared_runs_do_not_require_a_usable_launcher() {
    for rex_installed in [false, true] {
        for foreground in [false, true] {
            let fixture = compatibility_profile("tmux", rex_installed);
            fixture.e.configure(|config| {
                config["launcher"]["use"] = toml::Value::Array(vec![]);
            });
            fixture.e.configure(|config| {
                config["harnesses"]["local"]["args"] =
                    toml::Value::try_from(["-c", "exit 0"]).unwrap();
            });
            let id = fixture.e.create(&["Local entry", "--type", "research"]);
            let mut args = vec!["run", &id];
            args.push(if foreground {
                "--foreground"
            } else {
                "--print"
            });
            let result = resume::success(legacy_command(&fixture), &args);
            let issue = fixture.e.ok(&["show", &id, "--with", "runs"]);
            assert_eq!(issue["runs"][0]["id"], result["run_id"]);
            assert!(issue["runs"][0]["launcher"].is_null(), "{issue}");
            assert!(issue["runs"][0]["terminal"].is_null(), "{issue}");
            if foreground {
                assert_eq!(result["exit_code"], 0);
                assert_eq!(issue["state"], "open");
                assert!(issue["claim"].is_null());
            } else {
                assert_eq!(issue["state"], "claimed");
                assert!(issue["claim"]["launcher"].is_null());
                assert!(issue["claim"]["terminal"].is_null());
            }
            assert_eq!(fixture.text("trace"), "");
            assert_eq!(fixture.text("rex-calls"), "");
        }
    }
}

#[test]
fn mixed_launcher_unknown_liveness_never_wakes_reaps_or_cleans_up_unverified_targets() {
    for profile in ["tmux", "hc"] {
        let fixture = compatibility_profile(profile, true);
        // The probe is part of the launch route. Its execution failure is
        // unknown liveness, distinct from changing the recorded operation.
        fixture.e.configure(|config| {
            config["launcher"]["profiles"][profile]
                .as_table_mut()
                .unwrap()
                .insert(
                    "exists".into(),
                    toml::Value::try_from(["missing-liveness-probe"]).unwrap(),
                );
        });
        let id = fixture
            .e
            .create(&["Unverified legacy worker", "--type", "research"]);
        let gate = fixture.e.gate(&id, "echo cannot safely wake; exit 1");
        resume::success(legacy_command(&fixture), &["worker", "tick", "legacy"]);
        let original = fixture.e.ok(&["show", &id])["claim"].clone();
        let before_operations = ["messages", "hc-messages", "closes", "rex-calls"]
            .map(|file| (file, fixture.text(file)));
        fixture.e.configure(|config| {
            config["launcher"]["use"] = toml::Value::try_from(["rex"]).unwrap();
        });
        fixture.e.wait_named(&id, &gate, &[]);
        let sessions = resume::success(legacy_command(&fixture), &["sessions"]);
        let session = sessions
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["issue"] == id)
            .unwrap();
        assert!(session["session_alive"].is_null(), "{session}");
        assert_eq!(session["diagnostics"]["launcher"], profile);
        assert_eq!(
            resume::success(legacy_command(&fixture), &["reap"]),
            json!([])
        );
        let queued = fixture
            .e
            .create(&["Waiting frees slot", "--type", "research"]);
        let tick = resume::success(
            legacy_command(&fixture),
            &["worker", "tick", "legacy", "--dry-run"],
        );
        assert_eq!(tick["occupied"], 0, "{tick}");
        assert_eq!(tick["attempts"][0]["occupies_slot"], false);
        assert_eq!(tick["results"][0]["issue"], queued);
        assert_eq!(tick["results"][0]["status"], "preview");
        assert!(fixture.e.ok(&["show", &queued])["claim"].is_null());
        let checked = resume::success(legacy_command(&fixture), &["queue", "run", &id]);
        assert_eq!(checked["results"][0]["result"], "failed", "{checked}");
        assert_eq!(fixture.e.ok(&["show", &id])["state"], "open");
        fixture.e.ok(&["close", &id]);
        let preview = resume::success(legacy_command(&fixture), &["gc", &id, "--dry-run"]);
        assert_eq!(
            preview["issues"][0]["session"]["status"], "skipped",
            "{preview}"
        );
        let gc = resume::success(legacy_command(&fixture), &["gc", &id]);
        assert_eq!(gc["issues"][0]["session"]["status"], "skipped", "{gc}");
        if profile == "tmux" {
            assert!(
                gc["issues"][0]["session"]["reason"]
                    .as_str()
                    .unwrap()
                    .contains("restore the recorded launcher's exists")
            );
            assert!(fixture.e.dir.path().join("sessions/$41").exists());
        }
        let history = fixture.e.ok(&["show", &id, "--with", "claims"]);
        assert_eq!(history["claims"][0]["launcher"], original["launcher"]);
        assert_eq!(history["claims"][0]["terminal"], original["terminal"]);
        for (file, before) in before_operations {
            assert_eq!(fixture.text(file), before, "{profile}: {file}");
        }
    }
}

#[test]
fn delayed_mixed_launcher_wake_cannot_finish_or_release_after_expiry_or_replacement() {
    for profile in ["tmux", "hc"] {
        for replaced in [false, true] {
            let fixture = compatibility_profile(profile, true);
            let path = fixture.e.trk_dir().join("config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            // hc has no built-in liveness operation; an explicit operator-supplied
            // probe is required before it can participate in automated wakes.
            config["launcher"]["profiles"][profile]
                .as_table_mut()
                .unwrap()
                .insert(
                    "exists".into(),
                    toml::Value::try_from(vec!["sh", "-c", "exit 0"]).unwrap(),
                );
            std::fs::write(&path, toml::to_string(&config).unwrap()).unwrap();
            let id = fixture
                .e
                .create(&["Delayed legacy wake", "--type", "research"]);
            let gate = fixture
                .e
                .gate(&id, "echo retained failure evidence; exit 1");
            resume::success(legacy_command(&fixture), &["worker", "tick", "legacy"]);
            fixture
                .e
                .wait_named(&id, &gate, &["--reason", "repair verification"]);
            let checked = resume::success(legacy_command(&fixture), &["queue", "run", &id]);
            assert_eq!(checked["results"][0]["result"], "woken", "{checked}");
            let restored = fixture.e.ok(&["show", &id])["claim"].clone();
            let (messages, address) = if profile == "tmux" {
                ("messages", "$41")
            } else {
                ("hc-messages", "worker/t147")
            };
            let delivered = fixture.text(messages);
            assert!(delivered.starts_with(address));
            assert!(delivered.contains("retained failure evidence"));
            let lease: jiff::Timestamp = restored["lease_until"].as_str().unwrap().parse().unwrap();
            let after = (lease + jiff::SignedDuration::from_secs(1)).to_string();
            fixture
                .e
                .at(&after, &["note", &id, "sweep delayed wake expiry"]);
            assert_eq!(fixture.e.ok(&["show", &id])["state"], "open");
            if replaced {
                fixture
                    .e
                    .ok(&["claim", &id, "--as", "agent:omp:replacement"]);
            }
            let before = fixture.e.ok(&["show", &id, "--with", "all"]);
            for operation in ["renew", "close", "release"] {
                let output = legacy_command(&fixture)
                    .env("TRK_ACTOR", restored["actor"].as_str().unwrap())
                    .env("TRK_RUN_ID", restored["run_id"].as_str().unwrap())
                    .env(
                        "TRK_AUTHORITY_GENERATION",
                        restored["authority_generation"].to_string(),
                    )
                    .args(["--json", operation, &id])
                    .output()
                    .unwrap();
                assert!(
                    !output.status.success(),
                    "{profile}: {operation}: {output:?}"
                );
                let response: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(response["ok"], false, "{response}");
                assert_eq!(fixture.e.ok(&["show", &id, "--with", "all"]), before);
                assert_eq!(fixture.text(messages), delivered);
            }
            assert_eq!(fixture.text("rex-calls"), "");
        }
    }
}

#[test]
fn managed_tool_context_loss_refuses_authority_and_explicit_original_context_works() {
    let fixture = compatibility_profile("tmux", false);
    let other = compatibility_profile("tmux", false);
    let id = fixture
        .e
        .create(&["Original managed project", "--type", "research"]);
    let other_id = other.e.create(&["Unrelated project", "--type", "research"]);
    resume::success(legacy_command(&fixture), &["run", &id]);
    let original = fixture.e.ok(&["show", &id])["claim"].clone();
    let other_before = other.e.ok(&["show", &other_id, "--with", "all"]);
    for context in ["missing-actor", "wrong-project", "missing-project"] {
        let mut command = legacy_command(&fixture);
        command.env("TRK_RUN_ID", original["run_id"].as_str().unwrap());
        if context == "missing-actor" {
            command.env_remove("TRK_ACTOR");
        } else {
            command
                .env("TRK_ACTOR", original["actor"].as_str().unwrap())
                .env(
                    "TRK_HOME",
                    if context == "wrong-project" {
                        other.e.trk_dir()
                    } else {
                        fixture.e.dir.path().join("missing-project/.trk")
                    },
                );
        }
        let output = command.args(["--json", "renew", &id]).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        let response: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(response["ok"], false, "{response}");
        assert_eq!(
            other.e.ok(&["show", &other_id, "--with", "all"]),
            other_before
        );
        assert_eq!(fixture.e.ok(&["show", &id])["claim"], original);
    }
    let alias = fixture.e.dir.path().join("home-alias");
    std::os::unix::fs::symlink(fixture.e.trk_dir(), &alias).unwrap();
    let mut identity_command = legacy_command(&fixture);
    identity_command
        .env("TRK_HOME", &alias)
        .env("TRK_ACTOR", original["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", original["run_id"].as_str().unwrap());
    let identity = resume::success(identity_command, &["whoami"]);
    assert_eq!(identity["actor"], original["actor"]);
    assert_eq!(
        identity["home"],
        json!(fixture.e.trk_dir().canonicalize().unwrap())
    );
    let mut command = legacy_command(&fixture);
    command
        .env("TRK_HOME", fixture.e.trk_dir())
        .env("TRK_ACTOR", original["actor"].as_str().unwrap())
        .env("TRK_RUN_ID", original["run_id"].as_str().unwrap());
    let renewed = resume::success(command, &["renew", &id]);
    assert_eq!(renewed["run_id"], original["run_id"]);
    assert_eq!(
        other.e.ok(&["show", &other_id, "--with", "all"]),
        other_before
    );
}

#[test]
fn mixed_launcher_cleanup_uses_original_tmux_and_preserves_unrelated_sessions() {
    let fixture = compatibility_profile("tmux", true);
    let id = fixture
        .e
        .create(&["Finished tmux run", "--type", "research"]);
    resume::success(legacy_command(&fixture), &["run", &id]);
    fixture.e.configure(|config| {
        config["launcher"]["use"] = toml::Value::try_from(["rex"]).unwrap();
    });
    let unrelated = fixture.e.dir.path().join("sessions/unrelated");
    std::fs::write(&unrelated, "user-owned").unwrap();
    fixture.e.ok(&["close", &id, "--force"]);
    let historical = fixture.e.ok(&["show", &id, "--with", "all"]);
    let gc = resume::success(legacy_command(&fixture), &["gc", &id]);
    assert_eq!(gc["issues"][0]["session"]["status"], "removed", "{gc}");
    assert_eq!(fixture.text("closes"), "$41\n");
    assert!(!fixture.e.dir.path().join("sessions/$41").exists());
    assert_eq!(std::fs::read_to_string(unrelated).unwrap(), "user-owned");
    assert_eq!(fixture.text("rex-calls"), "");
    // Offline reads retain the full original route after terminal collection.
    std::fs::remove_file(fixture.bin.join("tmux")).unwrap();
    let after = resume::success(legacy_command(&fixture), &["show", &id, "--with", "all"]);
    assert_eq!(after["claims"], historical["claims"]);
    assert_eq!(after["runs"], historical["runs"]);
    assert_eq!(after["state"], "closed");
}
