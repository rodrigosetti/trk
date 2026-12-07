//! Execute a schema-2 compiler result; configuration is never re-resolved after dispatch.

use super::*;
use trk_agent::plan::{
    Availability, AvailabilityKind, CompileInput, Overrides, RunPlan, SessionContext,
};
use trk_core::config_v2::Workspace;

fn executable(command: &str, plan: &RunPlan) -> bool {
    let usable = |path: PathBuf| {
        std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
    };
    if command.contains('/') {
        let path = Path::new(command);
        return usable(if path.is_absolute() {
            path.to_owned()
        } else {
            plan.workspace.cwd.join(path)
        });
    }
    plan.execution
        .env
        .get("PATH")
        .is_some_and(|path| std::env::split_paths(path).any(|dir| usable(dir.join(command))))
}

fn launcher_profile(candidate: &trk_agent::plan::LauncherCandidate, env: &Env) -> Result<Launcher> {
    let defaults = &env
        .schema2
        .as_ref()
        .expect("schema-2 environment")
        .catalog
        .settings
        .launcher;
    launcher::from_schema2(&candidate.name, &candidate.profile, defaults)
}

fn choose_launcher(plan: &mut RunPlan, env: &Env) -> Result<Launcher> {
    for index in 0..plan.launchers.len() {
        let profile = launcher_profile(&plan.launchers[index], env)?;
        // Rex preflight must follow the durable run/worker reservation.
        let available = profile.is_rex() || profile.is_available();
        let decision = if available {
            Availability::Available
        } else {
            Availability::Unavailable
        };
        plan.launchers[index].availability = decision.clone();
        for candidate in &mut plan.availability {
            if matches!(candidate.kind, AvailabilityKind::Launcher)
                && candidate.name == plan.launchers[index].name
            {
                candidate.availability = decision.clone();
            }
        }
        if available {
            if !profile.is_herdr()
                && !profile.is_rex()
                && profile.start.as_ref().is_none_or(|argv| argv.is_empty())
            {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    format!(
                        "launcher.{}.start requires a nonempty argv",
                        plan.launchers[index].name
                    ),
                ));
            }
            return Ok(profile);
        }
    }
    Err(
        Error::new(Code::ConfigInvalid, "launcher.use: no available launcher")
            .with_detail("plan", plan.inspection())
            .with_hint("configure an available launcher or use `trk run --foreground`"),
    )
}

fn shell_command(plan: &RunPlan, binary: &Path, id: &str, actor: &str) -> String {
    let mut shell = format!(
        "cd {} && exec env -u TRK_RUN_ID -u TRK_AUTHORITY_GENERATION",
        harness::sh_quote(&plan.workspace.cwd.to_string_lossy())
    );
    for (key, value) in &plan.execution.env {
        shell.push_str(&format!(" {}={}", key, harness::sh_quote(value)));
    }
    for arg in [
        binary.to_string_lossy().as_ref(),
        "session",
        "supervise",
        "--issue",
        id,
        "--actor",
        actor,
        "--",
    ]
    .into_iter()
    .chain(plan.execution.argv.iter().map(String::as_str))
    {
        shell.push(' ');
        shell.push_str(&harness::sh_quote(arg));
    }
    shell
}

fn write_files(
    plan: &RunPlan,
    env: &Env,
    session_dir: &Path,
    checkout: Option<&Path>,
    id: &str,
    base: &str,
) -> Result<Vec<String>> {
    if let (Some(checkout), Some(worktree)) = (checkout, plan.workspace.worktree.as_deref()) {
        let decision = select_worktree(checkout, worktree, id)?;
        ensure_worktree(checkout, worktree, id, base, decision)?;
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(session_dir)?;
    std::fs::create_dir_all(&plan.workspace.cwd)?;
    let installed =
        crate::skill::install(&plan.workspace.cwd, checkout.is_some(), &env.user.skill)?;
    for (path, content) in &plan.execution.files {
        let path = Path::new(path);
        if let Some(parent) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)?;
        }
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        file.set_len(0)?;
        file.write_all(content.as_bytes())?;
        if checkout.is_some()
            && let Ok(relative) = path.strip_prefix(&plan.workspace.cwd)
        {
            crate::env::git_exclude(
                &plan.workspace.cwd,
                &format!("/{}", relative.to_string_lossy()),
            );
        }
    }
    Ok(installed.warnings)
}

pub(super) fn run(
    env: &Env,
    args: &RunArgs,
    id: &str,
    title: &str,
    worker: Option<(&str, usize, bool)>,
) -> Result<Out> {
    let config = env.schema2.as_ref().expect("schema-2 environment");
    let human = env.actor()?;
    // Reading and compilation precede writes, claims, availability probes and session preparation.
    let (_snapshot, read_store) = env.snapshot_store()?;
    let (mut issue, epics) = read_store.read(Some(human), |c| {
        Ok((
            c.show(
                id,
                With {
                    deps: true,
                    notes: true,
                    ..Default::default()
                },
            )?,
            c.epics(false)?,
        ))
    })?;
    drop(read_store);
    let uuid = uuid::Uuid::new_v4().to_string();
    let session_dir = env.sessions_dir().join(&uuid);
    let checkout = env.checkout();
    // Git discovery returns physical roots; use the same identity for explicit TRK_DIR aliases.
    let project_root = std::fs::canonicalize(&env.root)?;
    let worktree = checkout.as_ref().map(|_| env.worktrees_dir().join(id));
    let base = env.base();
    let binary = PathBuf::from(trk_bin());
    let mut trk_env = BTreeMap::from([("TRK_DIR".into(), env.dir_env())]);
    if let Some(path) = &env.config.user_path {
        trk_env.insert("TRK_USER_DIR".into(), path.to_string_lossy().into_owned());
    }
    if let Ok(path) = std::env::var("PATH") {
        trk_env.insert("PATH".into(), path);
    }
    let overrides = Overrides {
        agent: args.agent.clone(),
        harness: args.harness.clone(),
        model: args.model.clone(),
        ..Default::default()
    };
    let compile =
        |issue: &Value, actor: &str, terminal: &str, trk_env: &BTreeMap<String, String>| {
            config.compiler().compile(CompileInput {
                issue,
                epics: &epics,
                overrides: overrides.clone(),
                session: SessionContext {
                    project_root: &project_root,
                    checkout_root: env.project_git.as_ref().map(|git| git.toplevel.as_path()),
                    issue_worktree: worktree.as_deref(),
                    session_dir: &session_dir,
                    is_git: checkout.is_some(),
                    base: &base,
                    actor,
                    terminal,
                    trk_bin: &binary,
                    trk_env,
                },
            })
        };
    // A pure first pass determines identity and launcher candidates. Final rendering uses
    // the same immutable catalog, with the actual prospective actor and terminal.
    let preliminary = compile(
        &issue,
        "agent:preview:prospective",
        &format!("trk-{id}"),
        &trk_env,
    )?;
    let harness_name = preliminary.harness.reference.identity.name.clone();
    let agent_name = preliminary.agent.reference.identity.name.clone();
    let actor = format!("agent:{harness_name}:{uuid}");
    ActorId::parse(&actor)?;
    let mut selected = None;
    let mut decisions = preliminary;
    if !args.dry_run && !args.print && !args.foreground {
        selected = Some(choose_launcher(&mut decisions, env)?);
    }
    let naming = selected.clone().unwrap_or_default();
    let project = env.root.file_name().unwrap_or_default().to_string_lossy();
    let issue_type = issue["type"].as_str().unwrap_or_default().to_owned();
    let mut terminal = naming.terminal_name(&[
        ("id", id),
        ("prefix", &env.user.issues.prefix),
        ("project", &project),
        ("agent", &agent_name),
        ("type", &issue_type),
    ]);
    issue["state"] = json!("claimed");
    issue["claim"] = json!({"actor": actor, "agent": agent_name, "worktree": decisions.workspace.worktree, "terminal": selected.as_ref().map(|_| &terminal), "launcher": selected.as_ref().and_then(|launcher| launcher.name.as_deref())});
    let mut plan = compile(&issue, &actor, &terminal, &trk_env)?;
    if let Some(note) = args.note.as_deref() {
        plan.briefing
            .push_str(&format!("\n\n## One-time prompt note\n\n{note}"));
    }
    plan.availability = decisions.availability;
    for (target, source) in plan.launchers.iter_mut().zip(decisions.launchers) {
        target.availability = source.availability;
    }
    if !args.dry_run && !args.print {
        use trk_core::config_v2::Reasoning;
        let thinking = plan.reasoning.map(|reasoning| match reasoning {
            Reasoning::None => "off",
            Reasoning::Minimal => "minimal",
            Reasoning::Low => "low",
            Reasoning::Medium => "medium",
            Reasoning::High => "high",
            Reasoning::Xhigh => "xhigh",
        });
        qualify_launch(
            &harness_name,
            selected.as_ref(),
            plan.model.as_deref(),
            thinking,
        )?;
    }
    if !args.dry_run && !args.print {
        let available = executable(&plan.execution.argv[0], &plan);
        plan.availability[0].availability = if available {
            Availability::Available
        } else {
            Availability::Unavailable
        };
        if !available {
            return Err(Error::new(
                Code::ConfigInvalid,
                format!(
                    "harness command {:?} is not executable on the launch PATH",
                    plan.execution.argv[0]
                ),
            )
            .with_detail("plan", plan.inspection()));
        }
    }
    if let (Some(checkout), Some(worktree)) = (&checkout, &plan.workspace.worktree) {
        select_worktree(checkout, worktree, id)?;
    }
    let mut snapshot = plan.inspection();
    snapshot["identity"] = json!({"actor": actor, "on_behalf_of": human, "terminal": selected.as_ref().map(|_| &terminal), "launcher": selected.as_ref().and_then(|launcher| launcher.name.as_deref()), "session_dir": session_dir});
    if args.dry_run {
        return Ok(Out::Text(crate::render::kv(&snapshot, 0), snapshot));
    }
    let mut store = launch_store(env)?;
    let claim_opts = ClaimOpts {
        lease: None,
        worktree: plan
            .workspace
            .worktree
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned()),
        host: hostname().map(str::to_owned),
        agent: Some(agent_name.clone()),
        terminal: selected
            .as_ref()
            .filter(|l| !l.is_rex())
            .map(|_| terminal.clone()),
        launcher: selected.as_ref().and_then(|launcher| launcher.name.clone()),
        force: false,
        on_behalf_of: Some(human.to_owned()),
    };
    let mut attempt = None;
    let run = store.write(&actor, false, |c| {
        if let Some((name, slots, supervised)) = worker {
            attempt = Some(
                if supervised {
                    c.reserve_enabled_worker(name, slots, id, claim_opts)?
                } else {
                    c.reserve_worker(name, slots, id, claim_opts)?
                }
                .ok_or_else(|| {
                    Error::new(
                        Code::Busy,
                        format!("worker {name} is disabled or has no free slots"),
                    )
                    .with_detail("worker_full", true)
                })?,
            );
        } else {
            c.claim(id, claim_opts)?;
        }
        let claim = c.active_claim(id)?.expect("new claim");
        let run = c.prepare_run(
            claim.id,
            RunOpts {
                branch: plan.workspace.worktree.as_ref().map(|_| id.to_owned()),
                launch_intent: Some(uuid::Uuid::new_v4().to_string()),
            },
        )?;
        issue["claim"]["run_id"] = json!(run.id);
        issue["claim"]["authority_generation"] = json!(run.authority_generation);
        trk_env.insert("TRK_RUN_ID".into(), run.id.clone());
        let mut prepared = compile(&issue, &actor, &terminal, &trk_env)?;
        if let Some(note) = args.note.as_deref() {
            prepared
                .briefing
                .push_str(&format!("\n\n## One-time prompt note\n\n{note}"));
        }
        prepared.availability = std::mem::take(&mut plan.availability);
        for (target, source) in prepared.launchers.iter_mut().zip(&plan.launchers) {
            target.availability = source.availability.clone();
        }
        plan = prepared;
        let identity = snapshot["identity"].take();
        snapshot = plan.inspection();
        snapshot["identity"] = identity;
        snapshot["identity"]["run_id"] = json!(run.id);
        snapshot["run_id"] = json!(run.id);
        // Append-only, claim-linked snapshot survives later config edits and session GC.
        c.event(
            Some(id),
            "set",
            json!({"claim": claim.id, "launch_plan": snapshot}),
        )?;
        Ok(run)
    })?;
    let undo = |store: &mut trk_core::Store, reason: &str| {
        let _ = store.write(&actor, false, |c| {
            c.run_launch_failed(&run.id, reason)?;
            if c.active_claim(id)?
                .is_some_and(|claim| claim.actor == actor)
            {
                c.release_claim(id, false, Some(reason))?;
            }
            Ok(())
        });
    };
    let warnings = write_files(&plan, env, &session_dir, checkout.as_deref(), id, &base)
        .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
    if args.print {
        return Ok(Out::Text(crate::render::kv(&snapshot, 0), snapshot));
    }
    let shell = shell_command(&plan, &binary, id, &actor);
    if args.foreground {
        store.write(&actor, false, |c| c.run_phase(&run.id, "launching"))?;
        let status = foreground_status(&shell)
            .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
        store.write(&actor, false, |c| c.run_session_ended())?;
        return Ok(Out::Text(
            format!("{harness_name} exited ({status})"),
            json!({"issue": id, "actor": actor, "run_id": run.id, "exit_code": status.code(), "plan": snapshot}),
        ));
    }
    let launcher = selected.expect("background launcher");
    let cwd = plan.workspace.cwd.to_string_lossy().into_owned();
    let mut vars = BTreeMap::from([
        ("name", terminal.clone()),
        ("cwd", cwd.clone()),
        ("shell_command", shell),
        ("title", title.to_owned()),
    ]);
    if !store.write(&actor, false, |c| {
        if let Some((name, _, true)) = worker
            && !c.worker_setting(name)?.enabled
        {
            c.release_claim(id, false, Some("worker stopped before launch"))?;
            return Ok(false);
        }
        if let Some(attempt) = &attempt {
            c.worker_phase(&attempt.id, "launching")
        } else {
            c.run_phase(&run.id, "launching")
        }
    })? {
        return Err(
            Error::new(Code::InvalidState, "worker attempt ended before launch").with_issue(id),
        );
    }
    let (output, placement) = if launcher.is_rex() {
        terminal = super::rex_start(
            env,
            &mut store,
            &run,
            &launcher,
            &plan.workspace.cwd,
            RexInput {
                argv: &plan.execution.argv,
                environment: &plan.execution.env,
                session_dir: &session_dir,
                instructions: &plan.instructions,
                briefing: &plan.briefing,
                source_actor: human,
            },
        )?;
        (String::new(), None)
    } else if launcher.is_herdr() {
        let (address, placement) = match crate::herdr::start(
            title,
            &cwd,
            &vars["shell_command"],
            matches!(plan.workspace.kind, Workspace::ProjectRoot),
            &session_dir,
        ) {
            Ok(launched) => launched,
            Err(failure) => {
                return Err(super::herdr_launch_error(
                    &mut store, &actor, &run, failure,
                )?);
            }
        };
        terminal = address;
        (String::new(), Some(placement))
    } else {
        let output = launcher::capture(launcher.start.as_deref().expect("validated start"), &vars)
            .inspect_err(|error| {
                if attempt.is_none() {
                    undo(&mut store, &format!("launch failed: {error}"));
                } else {
                    let _ = store.write(&actor, false, |c| {
                        c.run_launch_failed(&run.id, &error.to_string())
                    });
                }
            })?;
        if !output.success {
            if attempt.is_none() {
                undo(&mut store, &format!("launch failed: {}", output.text));
            } else {
                let _ = store.write(&actor, false, |c| {
                    c.run_launch_failed(&run.id, &output.text)
                });
            }
            return Err(Error::new(
                Code::Internal,
                format!("launcher start failed: {}", output.text),
            )
            .with_issue(id));
        }
        if let Some(address) = launcher
            .start_address(&output.stdout)
            .inspect_err(|error| {
                let _ = store.write(&actor, false, |c| {
                    c.run_launch_failed(&run.id, &error.to_string())
                });
            })?
        {
            terminal = address;
        }
        (output.text, None)
    };
    if !launcher.is_rex() {
        store.write(&actor, false, |c| {
            if c.active_claim(id)?
                .is_some_and(|claim| claim.actor == actor)
            {
                c.bind_terminal(id, &terminal)?;
            }
            if let Some(attempt) = &attempt {
                c.worker_phase(&attempt.id, "started")?;
            } else {
                c.run_phase(&run.id, "started")?;
            }
            Ok(())
        })?;
    }
    vars.insert("name", terminal.clone());
    let mut sent = false;
    if launcher.is_rex() && harness_name == "omp" && plan.execution.send_briefing {
        std::thread::sleep(Duration::from_secs(launcher.send_delay.unwrap_or(5)));
        let record = store
            .read(None, |c| c.rex_run(&run.id))?
            .expect("started Rex run");
        match crate::rex::send(&record, &delivery("briefing", human, &plan.briefing)) {
            Ok(()) => sent = true,
            Err(error) => eprintln!("warning: sending the briefing failed: {error}"),
        }
    }
    if !launcher.is_rex()
        && plan.execution.send_briefing
        && let Some(send) = &launcher.send
    {
        std::thread::sleep(Duration::from_secs(launcher.send_delay.unwrap_or(5)));
        vars.insert("text", delivery("briefing", human, &plan.briefing));
        let (ok, output) = send_with_retry(
            send,
            &vars,
            launcher.send_retries,
            launcher.send_retry_delay,
        )?;
        if !ok {
            eprintln!("warning: sending the briefing failed: {output}");
        }
        sent = ok;
    }
    Ok(Out::Text(
        format!(
            "Started {agent_name} ({harness_name}) on {id} in terminal {terminal}\n  cwd {cwd}"
        ),
        json!({"issue": id, "run_id": run.id, "agent": agent_name, "harness": harness_name, "actor": actor, "terminal": terminal, "worktree": plan.workspace.worktree, "session_dir": session_dir, "launcher": launcher.name, "launcher_output": output, "briefing_sent": sent, "placement": placement, "warnings": warnings, "plan": snapshot}),
    ))
}
