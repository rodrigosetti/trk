use super::*;
use std::collections::BTreeMap;
use std::io::Read;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Child, ExitStatus};
use std::time::{Duration, Instant};

struct Project {
    env: Env,
    bin: PathBuf,
}

impl Project {
    fn fresh() -> Self {
        let env = Env::with_install(true);
        // Keep Env's committed repository, but not its installation or skill.
        std::fs::remove_dir_all(env.trk_dir()).unwrap();
        std::fs::remove_dir_all(env.repo().join(".agents")).unwrap();
        let bin = env.dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        for (name, target) in [("git", "/usr/bin/git"), ("sh", "/bin/sh")] {
            symlink(target, bin.join(name)).unwrap();
        }
        for (name, body) in [("omp", "exit 91"), ("tmux", "[ \"$1\" = -V ] || exit 91")] {
            let path = bin.join(name);
            std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Self { env, bin }
    }

    fn command(&self) -> StdCommand {
        let mut command = self.env.std_cmd();
        command.env("PATH", &self.bin).env("NO_COLOR", "1");
        command
    }

    fn data(&self, args: &[&str]) -> Value {
        let mut command = self.command();
        command.arg("--json").args(args);
        if args.first() == Some(&"create") && self.config().get("schema").is_some() {
            command.args([
                "--field",
                "scope=Installer integration",
                "--field",
                "acceptance_criteria=Launch renders the selected route",
            ]);
        }
        let output = command.output().unwrap();
        let envelope: Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{args:?}: {error}: {output:?}"));
        assert!(output.status.success(), "{args:?}: {envelope:#}");
        assert_eq!(envelope["ok"], true, "{envelope:#}");
        envelope["data"].clone()
    }

    fn config(&self) -> toml::Value {
        toml::from_str(&std::fs::read_to_string(self.env.trk_dir().join("config.toml")).unwrap())
            .unwrap()
    }

    fn shared_seed(&self) {
        self.data(&["install", "--prefix", "shared"]);
        std::fs::create_dir_all(self.env.user_dir()).unwrap();
        let mut config = self.config();
        config["compute"]["default"] = "compute.shared".into();
        config["compute"].as_table_mut().unwrap().insert(
            "profiles".into(),
            toml::from_str(
                "[shared]\nextends = 'std.compute.normal'\nharness = 'harnesses.shared'\n",
            )
            .unwrap(),
        );
        config.as_table_mut().unwrap().insert(
            "harnesses".into(),
            toml::from_str("[shared]\nextends = 'std.harnesses.omp'\ncommand = 'omp'\n").unwrap(),
        );
        config.as_table_mut().unwrap().insert(
            "agents".into(),
            toml::from_str(
                "[shared]\nextends = 'std.agents.implementer'\ninstructions = ['prompts.shared']\n",
            )
            .unwrap(),
        );
        config.as_table_mut().unwrap().insert(
            "prompts".into(),
            toml::from_str("[shared]\nsource = 'file'\npath = 'prompts/shared.j2'\n").unwrap(),
        );
        config.as_table_mut().unwrap().insert("routes".into(), toml::from_str(
            "[change]\ntype = 'std.types.change'\nagent = 'agents.shared'\nworkflow = 'std.workflows.repository_change'\n"
        ).unwrap());
        std::fs::write(
            self.env.user_dir().join("config.toml"),
            toml::to_string(&config).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(self.env.user_dir().join("prompts")).unwrap();
        std::fs::write(
            self.env.user_dir().join("prompts/shared.j2"),
            "Shared customized instructions {{ issue.id }}",
        )
        .unwrap();
        std::fs::remove_dir_all(self.env.trk_dir()).unwrap();
        std::fs::remove_dir_all(self.env.repo().join(".agents")).unwrap();
    }

    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        for (label, root) in [
            ("project", self.env.repo()),
            ("shared", self.env.user_dir()),
            ("home", self.env.dir.path().join("home")),
        ] {
            snapshot_tree(&root, Path::new(label), &mut files);
        }
        let exclude = self.env.repo().join(".git/info/exclude");
        if exclude.exists() {
            files.insert(
                PathBuf::from("project/.git/info/exclude"),
                std::fs::read(exclude).unwrap(),
            );
        }
        files
    }
}

fn snapshot_tree(root: &Path, key: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
    let metadata = match std::fs::symlink_metadata(root) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => panic!("snapshot {}: {error}", root.display()),
    };
    if metadata.is_dir() {
        files.insert(key.to_owned(), b"directory".to_vec());
        for entry in std::fs::read_dir(root).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != ".git" {
                snapshot_tree(&entry.path(), &key.join(entry.file_name()), files);
            }
        }
    } else if metadata.file_type().is_symlink() {
        files.insert(
            key.to_owned(),
            format!("symlink:{}", std::fs::read_link(root).unwrap().display()).into_bytes(),
        );
    } else {
        files.insert(key.to_owned(), std::fs::read(root).unwrap());
    }
}

/// Both stdin and stdout are real terminals. Echo is disabled so assertions
/// observe the CLI's output, not the answers sent by the test. Every wait has a
/// deadline, and unwinding always reaps the child.
struct Session {
    terminal: Option<std::fs::File>,
    child: Child,
    output: Vec<u8>,
    deadline: Instant,
}

impl Session {
    fn start(project: &Project) -> Self {
        let (terminal, slave) = pty::pair();
        // SAFETY: the descriptors are live and termios is initialized before use.
        unsafe {
            let mut attributes = std::mem::MaybeUninit::<libc::termios>::zeroed();
            assert_eq!(
                libc::tcgetattr(slave.as_raw_fd(), attributes.as_mut_ptr()),
                0
            );
            let mut attributes = attributes.assume_init();
            attributes.c_lflag &= !(libc::ECHO | libc::ECHONL);
            assert_eq!(
                libc::tcsetattr(slave.as_raw_fd(), libc::TCSANOW, &attributes),
                0
            );
            let flags = libc::fcntl(terminal.as_raw_fd(), libc::F_GETFL);
            assert!(flags >= 0);
            assert_eq!(
                libc::fcntl(
                    terminal.as_raw_fd(),
                    libc::F_SETFL,
                    flags | libc::O_NONBLOCK
                ),
                0
            );
        }
        let mut command = project.command();
        command.args(["install", "--guided"]);
        if !project.env.trk_dir().join("config.toml").exists() {
            command.args(["--prefix", "orch"]);
        }
        let child = command
            .stdin(slave.try_clone().unwrap())
            .stdout(slave.try_clone().unwrap())
            .stderr(slave)
            .spawn()
            .unwrap();
        Self {
            terminal: Some(terminal),
            child,
            output: Vec::new(),
            deadline: Instant::now() + Duration::from_secs(10),
        }
    }

    fn read_output(&mut self) {
        let mut buffer = [0; 4096];
        loop {
            match self.terminal.as_mut().unwrap().read(&mut buffer) {
                Ok(0) => break,
                Ok(count) => self.output.extend_from_slice(&buffer[..count]),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) if error.raw_os_error() == Some(libc::EIO) => break,
                Err(error) => panic!("PTY read failed: {error}"),
            }
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.output).replace("\r\n", "\n")
    }

    fn until(&mut self, needle: &str) -> String {
        self.until_from(needle, 0)
    }

    fn until_from(&mut self, needle: &str, offset: usize) -> String {
        loop {
            self.read_output();
            let text = self.text();
            if text[offset..].contains(needle) {
                return text;
            }
            assert!(
                self.child.try_wait().unwrap().is_none(),
                "guided install exited before {needle:?}: {text}"
            );
            assert!(
                Instant::now() < self.deadline,
                "waiting for {needle:?}: {text}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn answer(&mut self, prompt: &str, answer: &str) -> String {
        let mut text = self.until(prompt);
        if matches!(
            prompt,
            "Setup mode" | "Resource source" | "Harness" | "Launcher" | "Landing"
        ) {
            let offset = text.find(prompt).unwrap();
            text = self.until_from("Choice [1] (q cancels):", offset);
        }
        self.terminal
            .as_mut()
            .unwrap()
            .write_all(answer.as_bytes())
            .unwrap();
        text
    }

    fn confirm(&mut self, answer: &str) -> String {
        self.answer("Apply setup? [y/N]", answer)
    }

    fn finish(&mut self) -> (ExitStatus, String) {
        loop {
            self.read_output();
            if let Some(status) = self.child.try_wait().unwrap() {
                self.read_output();
                return (status, self.text());
            }
            assert!(
                Instant::now() < self.deadline,
                "guided install hung: {}",
                self.text()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn success(&mut self) -> String {
        let (status, text) = self.finish();
        assert!(status.success(), "{status}: {text}");
        text
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // A killed child's final slave close can wait for pending PTY output.
        drop(self.terminal.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn assert_next_create(text: &str) {
    assert_eq!(text.matches("Next:").count(), 1, "{text}");
    assert!(text.contains("Next: trk create"), "{text}");
}

fn agents_to_verification(session: &mut Session, landing: &str) -> String {
    session.answer("Setup mode", "2\n");
    selections_to_verification(session, landing)
}

fn selections_to_verification(session: &mut Session, landing: &str) -> String {
    let harness = session.answer("Harness", "1\n");
    assert!(harness.contains("omp"), "{harness}");
    let launcher = session.answer("Launcher", "2\n");
    assert!(launcher.contains("tmux"), "{launcher}");
    assert!(launcher.to_lowercase().contains("foreground"), "{launcher}");
    session.answer("Landing", landing);
    session.until("Verification command (empty skips verification):")
}

#[test]
fn tracking_preview_is_read_only_and_confirmed_setup_can_create_an_issue() {
    let project = Project::fresh();
    let before = project.snapshot();
    let mut session = Session::start(&project);
    session.answer("Setup mode", "\n");
    let preview = session.until("Apply setup? [y/N]");
    for target in [
        "config.toml",
        "trk.db",
        ".agents/skills/trk",
        "install-source.json",
    ] {
        assert!(
            preview.contains(target),
            "preview lacks {target}: {preview}"
        );
    }
    for skipped in [
        "Harness\n",
        "Launcher\n",
        "Landing\n",
        "Verification command",
    ] {
        assert!(
            !preview.contains(skipped),
            "tracking asked {skipped}: {preview}"
        );
    }
    assert_eq!(
        project.snapshot(),
        before,
        "preview wrote installation files"
    );
    assert!(!project.env.trk_dir().exists());
    session.confirm("yes\n");
    let output = session.success();
    assert_next_create(&output);
    assert_eq!(
        project.data(&["whoami"])["install_source"],
        json!({"status": "available", "source": {"kind": "bundle", "name": "builtin:standard@1", "composition": "local"}})
    );
    for relative in ["config.toml", "trk.db"] {
        assert!(project.env.trk_dir().join(relative).is_file(), "{relative}");
    }
    for resource in ["agents", "types", "prompts"] {
        assert!(!project.env.trk_dir().join(resource).exists(), "{resource}");
    }
    assert!(
        project
            .env
            .repo()
            .join(".agents/skills/trk/SKILL.md")
            .is_file()
    );
    let created = project.data(&["create", "Track a real issue"]);
    let id = created["id"].as_str().unwrap();
    assert!(id.starts_with("orch-"), "{created:#}");
    assert_eq!(project.data(&["show", id])["title"], "Track a real issue");
}

#[test]
fn agents_save_selected_harness_foreground_local_and_literal_verification() {
    let project = Project::fresh();
    let before = project.snapshot();
    let mut session = Session::start(&project);
    agents_to_verification(&mut session, "1\n");
    let verification = "printf 'do not run during setup' > guided-verify-ran";
    session.answer(
        "Verification command (empty skips verification):",
        &format!("{verification}\n"),
    );
    let preview = session.until("Apply setup? [y/N]");
    assert!(preview.contains(verification), "{preview}");
    assert!(
        preview.contains("Compute default ([compute] default), resolved profile: normal"),
        "{preview}"
    );
    assert_eq!(
        project.snapshot(),
        before,
        "preview executed verification or wrote files"
    );
    session.confirm("y\n");
    assert_next_create(&session.success());
    let config = project.config();
    assert_eq!(
        config["compute"]["default"].as_str(),
        Some("std.compute.normal")
    );
    assert!(config["launcher"]["use"].as_array().unwrap().is_empty());
    assert_eq!(config["use"].as_str(), Some("std.compositions.local"));
    assert_eq!(config["run"]["verify"].as_str(), Some(verification));
    assert!(!project.env.repo().join("guided-verify-ran").exists());
    assert!(
        project.data(&["create", "Ready for an agent"])["id"]
            .as_str()
            .unwrap()
            .starts_with("orch-")
    );
}

#[test]
fn github_landing_and_empty_verification_keep_merging_enabled() {
    let project = Project::fresh();
    let mut session = Session::start(&project);
    let explanation = agents_to_verification(&mut session, "2\n");
    let lower = explanation.to_lowercase();
    assert!(
        lower.contains("skip") && lower.contains("verification"),
        "{explanation}"
    );
    assert!(
        lower.contains("not") && lower.contains("merge"),
        "{explanation}"
    );
    session.answer("Verification command (empty skips verification):", "\n");
    session.confirm("y\n");
    assert_next_create(&session.success());
    let config = project.config();
    assert_eq!(config["use"].as_str(), Some("std.compositions.github"));
    assert_eq!(config["run"]["verify"].as_str(), Some(""));
    assert_eq!(
        project.data(&["whoami"])["install_source"],
        json!({"status": "available", "source": {"kind": "bundle", "name": "builtin:standard@1", "composition": "github"}})
    );
    assert!(!project.env.trk_dir().join("prompts").exists());
    let created = project.data(&["create", "Land through review"]);
    let spec = project.data(&[
        "run",
        created["id"].as_str().unwrap(),
        "--dry-run",
        "--full",
    ]);
    assert_eq!(spec["landing_kind"], "github_pr");
    assert!(
        spec["instructions"]
            .as_str()
            .unwrap()
            .contains("gh pr create"),
        "{spec:#}"
    );
}

#[test]
fn cancellation_at_confirmation_quit_and_terminal_eof_never_install() {
    for answer in ["\n", "n\n", "q\n", "\x04"] {
        let project = Project::fresh();
        let before = project.snapshot();
        let mut session = Session::start(&project);
        session.answer("Setup mode", "1\n");
        session.confirm(answer);
        let output = session.success();
        assert!(output.to_lowercase().contains("cancel"), "{output}");
        assert_eq!(
            project.snapshot(),
            before,
            "cancel answer {answer:?} wrote files"
        );
    }
    for prompt in [
        "Setup mode",
        "Harness",
        "Launcher",
        "Landing",
        "Verification command (empty skips verification):",
    ] {
        let project = Project::fresh();
        let before = project.snapshot();
        let mut session = Session::start(&project);
        if prompt != "Setup mode" {
            session.answer("Setup mode", "2\n");
        }
        if matches!(
            prompt,
            "Launcher" | "Landing" | "Verification command (empty skips verification):"
        ) {
            session.answer("Harness", "1\n");
        }
        if matches!(
            prompt,
            "Landing" | "Verification command (empty skips verification):"
        ) {
            session.answer("Launcher", "2\n");
        }
        if prompt == "Verification command (empty skips verification):" {
            session.answer("Landing", "1\n");
        }
        session.answer(prompt, "q\n");
        let output = session.success();
        assert!(output.to_lowercase().contains("cancel"), "{output}");
        assert_eq!(project.snapshot(), before, "quit at {prompt} wrote files");
    }
}

#[test]
fn rerun_cancellation_preserves_database_config_custom_prompts_and_stale_skill() {
    let project = Project::fresh();
    std::fs::create_dir_all(project.env.trk_dir().join("prompts")).unwrap();
    project.data(&["install", "--prefix", "orch"]);
    let issue = project.data(&["create", "Keep my database"]);
    std::fs::write(
        project.env.trk_dir().join("prompts/briefing.md.j2"),
        "custom briefing\n",
    )
    .unwrap();
    let config_path = project.env.trk_dir().join("config.toml");
    let mut config = std::fs::read(&config_path).unwrap();
    config.extend_from_slice(b"\n# preserve these exact bytes\n");
    std::fs::write(config_path, config).unwrap();
    std::fs::write(
        project.env.repo().join(".agents/skills/trk/SKILL.md"),
        "custom stale skill\n",
    )
    .unwrap();
    for answer in ["n\n", "q\n", "\x04"] {
        let before = project.snapshot();
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        let preview = session.confirm(answer);
        for skipped in [
            "Resource source",
            "Harness\n",
            "Launcher\n",
            "Landing\n",
            "Verification command",
        ] {
            assert!(
                !preview.contains(skipped),
                "rerun asked {skipped}: {preview}"
            );
        }
        session.success();
        assert_eq!(
            project.snapshot(),
            before,
            "rerun cancellation changed bytes"
        );
    }
    assert_eq!(
        project.data(&["show", issue["id"].as_str().unwrap()])["title"],
        "Keep my database"
    );
}

#[test]
fn confirmed_rerun_preserves_custom_config_and_prompt_resources() {
    let project = Project::fresh();
    project.data(&["install", "--prefix", "orch"]);
    let config_path = project.env.trk_dir().join("config.toml");
    let mut config = project.config();
    config["run"]["verify"] = "echo custom verification".into();
    config["use"] = "std.compositions.github".into();
    let bytes = format!(
        "# user-owned configuration\n{}",
        toml::to_string(&config).unwrap()
    )
    .into_bytes();
    std::fs::write(&config_path, &bytes).unwrap();
    std::fs::create_dir_all(project.env.trk_dir().join("prompts")).unwrap();
    let prompt_path = project.env.trk_dir().join("prompts/briefing.md.j2");
    std::fs::write(&prompt_path, "My custom briefing {{ issue.id }}\n").unwrap();
    let issue = project.data(&["create", "Survive confirmed setup"]);
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.confirm("y\n");
    assert_next_create(&session.success());
    assert_eq!(std::fs::read(config_path).unwrap(), bytes);
    assert_eq!(
        std::fs::read_to_string(prompt_path).unwrap(),
        "My custom briefing {{ issue.id }}\n"
    );
    assert_eq!(
        project.data(&["show", issue["id"].as_str().unwrap()])["title"],
        "Survive confirmed setup"
    );
}

#[test]
fn usable_shared_setup_offers_bundle_or_inheritance_without_changing_shared_files() {
    for source in ["\n", "2\n"] {
        let project = Project::fresh();
        project.shared_seed();
        let before = project.snapshot();
        let shared_before: BTreeMap<_, _> = before
            .iter()
            .filter(|(path, _)| path.starts_with("shared"))
            .map(|(path, bytes)| (path.clone(), bytes.clone()))
            .collect();
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        let offered = session.answer("Resource source", source);
        assert!(offered.contains("Built-in bundle"), "{offered}");
        assert!(offered.contains("Shared inheritance"), "{offered}");
        if source != "2\n" {
            selections_to_verification(&mut session, "1\n");
            session.answer("Verification command (empty skips verification):", "\n");
        }
        let preview = session.until("Apply setup? [y/N]");
        assert!(preview.to_lowercase().contains("unchanged"), "{preview}");
        let expected_compute = if source == "2\n" { "shared" } else { "normal" };
        assert!(
            preview.contains(&format!(
                "Compute default ([compute] default), resolved profile: {expected_compute}"
            )),
            "{preview}"
        );
        assert_eq!(project.snapshot(), before, "shared preview wrote files");
        session.confirm("y\n");
        assert_next_create(&session.success());
        let expected_source = if source == "2\n" {
            json!({"kind": "shared"})
        } else {
            json!({"kind": "bundle", "name": "builtin:standard@1", "composition": "local"})
        };
        assert_eq!(
            project.data(&["whoami"])["install_source"]["source"],
            expected_source
        );
        let shared_after: BTreeMap<_, _> = project
            .snapshot()
            .into_iter()
            .filter(|(path, _)| path.starts_with("shared"))
            .collect();
        assert_eq!(shared_after, shared_before);
        for resource in ["agents", "types", "prompts"] {
            assert!(!project.env.trk_dir().join(resource).exists(), "{resource}");
        }
        let config = project.config();
        assert_eq!(config["schema"].as_integer(), Some(2));
        assert_eq!(config["issues"]["prefix"].as_str(), Some("orch"));
        if source == "2\n" {
            assert!(config.get("use").is_none());
            assert!(config.get("compute").is_none());
        } else {
            assert_eq!(
                config["compute"]["default"].as_str(),
                Some("std.compute.normal")
            );
        }
        let created = project.data(&["create", "Use selected resource source"]);
        let spec = project.data(&[
            "run",
            created["id"].as_str().unwrap(),
            "--dry-run",
            "--full",
        ]);
        if source == "2\n" {
            assert_eq!(spec["compute"]["reference"]["identity"]["name"], "shared");
            assert!(
                spec["instructions"]
                    .as_str()
                    .unwrap()
                    .contains("Shared customized instructions"),
                "{spec:#}"
            );
            let config_path = project.env.trk_dir().join("config.toml");
            let config_before = std::fs::read(&config_path).unwrap();
            let mut rerun = Session::start(&project);
            rerun.answer("Setup mode", "2\n");
            let preview = rerun.confirm("y\n");
            assert!(!preview.contains("Resource source"), "{preview}");
            assert!(!preview.contains("Verification command"), "{preview}");
            assert_next_create(&rerun.success());
            assert_eq!(std::fs::read(config_path).unwrap(), config_before);
            let shared_after: BTreeMap<_, _> = project
                .snapshot()
                .into_iter()
                .filter(|(path, _)| path.starts_with("shared"))
                .collect();
            assert_eq!(shared_after, shared_before);
            let spec = project.data(&[
                "run",
                created["id"].as_str().unwrap(),
                "--dry-run",
                "--full",
            ]);
            assert_eq!(spec["compute"]["reference"]["identity"]["name"], "shared");
        }
    }
}

#[test]
fn shared_inheritance_never_probes_launchers() {
    for mode in [
        "command-available",
        "command-unavailable",
        "qualified",
        "unavailable",
    ] {
        let project = Project::fresh();
        project.shared_seed();
        let config_path = project.env.user_dir().join("config.toml");
        let mut config: toml::Value =
            toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
        let marker = project.bin.join("launcher-probes");
        if mode.starts_with("command-") {
            let probe = project.bin.join("launcher-probe");
            std::fs::write(
                &probe,
                format!(
                    "#!/bin/sh\nprintf 'probe\\n' >> '{}'\nexit {}\n",
                    marker.display(),
                    if mode == "command-available" { 0 } else { 1 }
                ),
            )
            .unwrap();
            std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o755)).unwrap();
            config["launcher"] = toml::from_str::<toml::Value>(
                "use = ['probe']\n[profiles.probe]\navailable = ['launcher-probe']\nstart = ['sh']\n",
            )
            .unwrap();
        } else {
            install_detection::fake_rex(&project.bin, mode);
            config["launcher"] = toml::from_str::<toml::Value>(
                "use = ['rex']\n[profiles.rex]\ndriver = 'rex'\nserver = 'unix:///fixture/rex.sock'\n",
            )
            .unwrap();
        }
        std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        let offered = session.answer("Resource source", "2\n");
        assert!(offered.contains("Shared inheritance"), "{mode}: {offered}");
        session.confirm("y\n");
        let output = session.success();
        assert!(!output.contains("\nLauncher\n"), "{mode}: {output}");
        assert_eq!(
            project.data(&["whoami"])["install_source"]["source"],
            json!({"kind": "shared"})
        );
        for path in [marker, project.bin.join("rex-probes")] {
            let probes = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(probes.is_empty(), "{mode}: unexpected probes:\n{probes}");
        }
    }
}

#[test]
fn unusable_shared_config_does_not_offer_inheritance() {
    for problem in [
        "uninstalled harness",
        "missing default route",
        "invalid agent resources",
        "empty shared settings",
        "comment-only shared settings",
    ] {
        let project = Project::fresh();
        project.shared_seed();
        match problem {
            "uninstalled harness" => {
                let config_path = project.env.user_dir().join("config.toml");
                let mut config: toml::Value =
                    toml::from_str(&std::fs::read_to_string(&config_path).unwrap()).unwrap();
                config["harnesses"]["shared"]["command"] = "not-installed-guided-harness".into();
                std::fs::write(config_path, toml::to_string(&config).unwrap()).unwrap();
            }
            "missing default route" => {
                std::fs::write(project.env.user_dir().join("config.toml"),
                    "schema = 2\n[imports]\nstd = 'builtin:standard@1'\n[compute]\ndefault = 'std.compute.normal'\n"
                ).unwrap();
            }
            "invalid agent resources" => {
                std::fs::remove_file(project.env.user_dir().join("prompts/shared.j2")).unwrap();
            }
            "empty shared settings" | "comment-only shared settings" => {
                let text = if problem == "empty shared settings" {
                    ""
                } else {
                    "# shared settings are optional\n"
                };
                std::fs::write(project.env.user_dir().join("config.toml"), text).unwrap();
            }
            _ => unreachable!(),
        }
        let before = project.snapshot();
        let mut session = Session::start(&project);
        let prompts = agents_to_verification(&mut session, "1\n");
        assert!(!prompts.contains("Resource source"), "{problem}: {prompts}");
        session.answer("Verification command (empty skips verification):", "q\n");
        let output = session.success();
        assert!(output.to_lowercase().contains("cancel"), "{output}");
        assert_eq!(
            project.snapshot(),
            before,
            "{problem}: cancellation wrote files"
        );
    }
}

#[test]
fn quitting_the_shared_resource_question_preserves_both_layers() {
    let project = Project::fresh();
    project.shared_seed();
    let before = project.snapshot();
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.answer("Resource source", "q\n");
    session.success();
    assert_eq!(project.snapshot(), before);
}

#[test]
fn missing_harness_cancels_without_installing_and_missing_launcher_offers_foreground() {
    let project = Project::fresh();
    std::fs::remove_file(project.bin.join("omp")).unwrap();
    let before = project.snapshot();
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    let output = session.success();
    assert!(output.to_lowercase().contains("harness"), "{output}");
    assert!(output.to_lowercase().contains("cancel"), "{output}");
    assert_eq!(project.snapshot(), before);

    let project = Project::fresh();
    std::fs::remove_file(project.bin.join("tmux")).unwrap();
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.answer("Harness", "1\n");
    let launchers = session.answer("Launcher", "\n");
    assert!(
        launchers.to_lowercase().contains("foreground"),
        "{launchers}"
    );
    assert!(!launchers.contains("tmux"), "{launchers}");
    session.answer("Landing", "1\n");
    session.answer("Verification command (empty skips verification):", "\n");
    session.confirm("y\n");
    session.success();
    assert!(
        project.config()["launcher"]["use"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    assert!(project.data(&["create", "No launcher needed"])["id"].is_string());
}

#[test]
fn selected_launcher_is_saved_for_subsequent_runs() {
    let project = Project::fresh();
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.answer("Harness", "1\n");
    session.answer("Launcher", "1\n");
    session.answer("Landing", "1\n");
    session.answer("Verification command (empty skips verification):", "\n");
    session.confirm("y\n");
    session.success();
    assert_eq!(
        project.config()["launcher"]["use"].as_array().unwrap(),
        &[toml::Value::from("tmux")]
    );
    let created = project.data(&["create", "Use the selected terminal"]);
    assert_eq!(
        project.data(&[
            "run",
            created["id"].as_str().unwrap(),
            "--dry-run",
            "--full"
        ])["harness"]["reference"]["identity"]["name"],
        "omp"
    );
}

#[test]
fn qualified_rex_remains_a_choice_alongside_tmux_and_foreground() {
    for (answer, expected) in [("1\n", Some("rex")), ("2\n", Some("tmux")), ("3\n", None)] {
        let project = Project::fresh();
        install_detection::fake_rex(&project.bin, "qualified");
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        session.answer("Harness", "1\n");
        let choices = session.answer("Launcher", answer);
        for choice in ["rex", "tmux", "Foreground"] {
            assert!(choices.contains(choice), "{choices}");
        }
        session.answer("Landing", "1\n");
        session.answer("Verification command (empty skips verification):", "\n");
        session.confirm("y\n");
        session.success();
        let config = project.config();
        let names = config["launcher"]["use"].as_array().unwrap();
        match expected {
            Some(name) => assert_eq!(names, &[toml::Value::from(name)]),
            None => assert!(names.is_empty()),
        }
        if expected == Some("rex") {
            assert_eq!(
                config["launcher"]["profiles"]["rex"]["driver"].as_str(),
                Some("rex")
            );
            assert_eq!(
                config["launcher"]["profiles"]["rex"]["server"].as_str(),
                Some("unix:///fixture/rex.sock")
            );
        }
    }
}

#[test]
fn shared_launcher_preferences_do_not_hide_rex_from_the_builtin_picker() {
    for shared in [
        "schema = 2\n[launcher]\nuse = ['tmux']\n",
        "schema = 2\n[launcher]\nuse = []\n",
        "schema = 2\n[launcher.profiles.rex]\ndriver = 'rex'\nserver = 'unix:///other/rex.sock'\n",
    ] {
        let project = Project::fresh();
        std::fs::create_dir_all(project.env.user_dir()).unwrap();
        let path = project.env.user_dir().join("config.toml");
        std::fs::write(&path, shared).unwrap();
        install_detection::fake_rex(&project.bin, "qualified");
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        session.answer("Harness", "1\n");
        let choices = session.answer("Launcher", "1\n");
        assert!(choices.contains("1. rex"), "{choices}");
        session.answer("Landing", "1\n");
        session.answer("Verification command (empty skips verification):", "\n");
        session.confirm("y\n");
        session.success();
        let config = project.config();
        assert_eq!(config["launcher"]["use"][0].as_str(), Some("rex"));
        assert_eq!(
            config["launcher"]["profiles"]["rex"]["driver"].as_str(),
            Some("rex")
        );
        assert_eq!(
            config["launcher"]["profiles"]["rex"]["server"].as_str(),
            Some("unix:///fixture/rex.sock")
        );
        assert_eq!(std::fs::read_to_string(path).unwrap(), shared);
    }
}

#[test]
fn unavailable_rex_is_explained_and_keeps_other_launcher_choices() {
    for (mode, explanation) in [
        ("absent", "install Rex and make it available on PATH"),
        ("unavailable", "start Rex and retry"),
        ("old-api", "Rex API revision 31 or newer is required"),
        ("remote", "explicit local unix:///absolute/path.sock"),
        ("unattested", "local Unix peer principal"),
        ("missing-paste", "Rex api failed"),
    ] {
        let project = Project::fresh();
        install_detection::fake_rex(&project.bin, mode);
        let mut session = Session::start(&project);
        session.answer("Setup mode", "2\n");
        session.answer("Harness", "1\n");
        let choices = session.answer("Launcher", "1\n");
        assert!(choices.contains("Rex unavailable:"), "{mode}: {choices}");
        assert!(choices.contains(explanation), "{mode}: {choices}");
        assert!(!choices.contains("1. rex"), "{mode}: {choices}");
        assert!(choices.contains("1. tmux"), "{mode}: {choices}");
        assert!(choices.contains("2. Foreground"), "{mode}: {choices}");
        session.answer("Landing", "1\n");
        session.answer("Verification command (empty skips verification):", "\n");
        session.confirm("y\n");
        session.success();
        assert_eq!(
            project.config()["launcher"]["use"][0].as_str(),
            Some("tmux")
        );
    }
}

#[test]
fn unsupported_rex_harness_is_explained_without_probing_rex() {
    let project = Project::fresh();
    std::fs::rename(project.bin.join("omp"), project.bin.join("opencode")).unwrap();
    install_detection::fake_rex(&project.bin, "qualified");
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.answer("Harness", "1\n");
    let choices = session.answer("Launcher", "2\n");
    assert!(
        choices.contains("Rex unavailable: harness opencode does not support native Rex runs"),
        "{choices}"
    );
    assert!(!choices.contains("1. rex"), "{choices}");
    assert!(!project.bin.join("rex-probes").exists());
    session.answer("Landing", "1\n");
    session.answer("Verification command (empty skips verification):", "\n");
    session.confirm("y\n");
    session.success();
    let config = project.config();
    assert!(config["launcher"]["use"].as_array().unwrap().is_empty());
    assert_eq!(
        config["compute"]["profiles"]["installed"]["harness"].as_str(),
        Some("std.harnesses.opencode")
    );
}

#[test]
fn tracker_only_guided_setup_never_probes_rex() {
    let project = Project::fresh();
    install_detection::fake_rex(&project.bin, "qualified");
    let mut session = Session::start(&project);
    session.answer("Setup mode", "1\n");
    session.confirm("y\n");
    session.success();
    assert!(!project.bin.join("rex-probes").exists());
    let created = project.data(&["create", "Track without a launcher"]);
    assert_eq!(created["state"], "open");
}

#[test]
fn guided_rex_qualification_uses_the_chosen_native_harness() {
    let project = Project::fresh();
    std::fs::remove_file(project.bin.join("omp")).unwrap();
    for name in ["opencode", "pi"] {
        let path = project.bin.join(name);
        std::fs::write(&path, "#!/bin/sh\nexit 91\n").unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    install_detection::fake_rex(&project.bin, "qualified");
    let mut session = Session::start(&project);
    session.answer("Setup mode", "2\n");
    session.answer("Harness", "2\n");
    let choices = session.answer("Launcher", "1\n");
    assert!(choices.contains("1. rex"), "{choices}");
    session.answer("Landing", "1\n");
    session.answer("Verification command (empty skips verification):", "\n");
    session.confirm("y\n");
    session.success();
    let config = project.config();
    assert_eq!(
        config["compute"]["default"].as_str(),
        Some("std.compute.normal_pi")
    );
    assert_eq!(config["launcher"]["use"][0].as_str(), Some("rex"));
}
