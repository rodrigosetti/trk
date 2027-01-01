//! Compile and execute a schema-2 plan in the issue's selected context.

use std::fmt::Write as _;

use super::{
    ActorId, BTreeMap, ClaimOpts, Code, DirBuilderExt, Duration, Env, Error, Launcher,
    OpenOptionsExt, Out, Path, PathBuf, PermissionsExt, Replacement, Result, RexInput, RunArgs,
    RunOpts, State, Value, With, WorktreePlan, Write, delivery, ensure_worktree, foreground_status,
    harness, hostname, issue_branch, json, launch_store, launch_workspace, launcher,
    original_admission, qualify_launch, recorded_branch, require_ready, select_worktree,
    send_with_retry, trk_bin, worktree_identity,
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use trk_agent::plan::{
    Availability, AvailabilityKind, CompileInput, Overrides, RunPlan, SessionContext,
};
use trk_app::launch::{Destination, Launch, Preview};
use trk_core::adoption::WorkBinding;
use trk_core::config_v2::Workspace;
use trk_core::context::RunPaths;
use trk_core::model::Epic;
use trk_core::repository::Repository;
use trk_core::run::RunRecord;
use trk_core::worker::WorkerAttempt;
use uuid::Uuid;

use crate::server::drain::{CONTINUATION_ENV, STOP_ANCESTRY_ENV, stop_ancestry};

fn choose_launcher(plan: &mut RunPlan, env: &Env) -> Result<Launcher> {
    let mut evaluated = 0;
    let selected = launcher::select(
        plan.launchers
            .iter()
            .map(|candidate| (candidate.name.as_str(), &candidate.profile)),
        env,
        |name, available| {
            evaluated += 1;
            for candidate in &mut plan.availability {
                if matches!(candidate.kind, AvailabilityKind::Launcher) && candidate.name == name {
                    candidate.availability = if available {
                        Availability::Available
                    } else {
                        Availability::Unavailable
                    };
                }
            }
        },
    );
    for candidate in plan.launchers.iter_mut().take(evaluated) {
        if let Some(decision) = plan.availability.iter().find(|decision| {
            matches!(decision.kind, AvailabilityKind::Launcher) && decision.name == candidate.name
        }) {
            candidate.availability = decision.availability.clone();
        }
    }
    selected.map_err(|error| error.with_detail("plan", plan.inspection()))
}

fn check_selected_launcher(
    plan: &mut RunPlan,
    launcher: &Launcher,
    caller: Option<&trk_app::tracking::Caller>,
) -> Result<()> {
    if !launcher.is_rex() && !launcher.is_available(caller) {
        return Err(Error::new(
            Code::ConfigInvalid,
            "selected launcher is unavailable",
        ));
    }
    for candidate in &mut plan.launchers {
        if Some(&candidate.name) == launcher.name.as_ref() {
            candidate.availability = Availability::Available;
        }
    }
    for candidate in &mut plan.availability {
        if matches!(candidate.kind, AvailabilityKind::Launcher)
            && Some(&candidate.name) == launcher.name.as_ref()
        {
            candidate.availability = Availability::Available;
        }
    }
    Ok(())
}

fn shell_command(plan: &RunPlan, binary: &Path, id: &str, actor: &str) -> String {
    // The host launcher can finish admitted work during a drain; its new
    // session has independent intake, even before the launcher returns.
    let mut shell = format!(
        "cd {} && exec env -u TRK_RUN_ID -u TRK_AUTHORITY_GENERATION -u {CONTINUATION_ENV} -u {STOP_ANCESTRY_ENV}",
        harness::sh_quote(&plan.workspace.cwd.to_string_lossy())
    );
    if let Some(guard) = stop_ancestry() {
        let _ = write!(shell, " {STOP_ANCESTRY_ENV}={guard}");
    }
    for (key, value) in &plan.execution.env {
        if matches!(key.as_str(), CONTINUATION_ENV | STOP_ANCESTRY_ENV) {
            continue;
        }
        shell.push(' ');
        shell.push_str(key);
        shell.push('=');
        shell.push_str(&harness::sh_quote(value));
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

fn start_vars(shell: String, cwd: &str, title: &str, name: &str) -> BTreeMap<&'static str, String> {
    BTreeMap::from([
        ("shell_command", shell),
        ("cwd", cwd.to_owned()),
        ("title", title.to_owned()),
        ("name", name.to_owned()),
    ])
}

fn validate_message_transport<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> Result<()> {
    // Use a portable budget below common total exec limits, also respecting
    // Linux's 128 KiB per-argument limit (including a trailing NUL on 4 KiB pages).
    let mut remaining: usize = 128 * 1024;
    for part in parts {
        if part.contains(&0) {
            return Err(trk_core::error::invalid_field(
                "note",
                "launch text contains a NUL byte",
            ));
        }
        remaining = remaining.checked_sub(part.len() + 1).ok_or_else(|| {
            trk_core::error::invalid_field(
                "note",
                "launch message is too large for the selected profile",
            )
        })?;
    }
    Ok(())
}

fn validate_message_command(
    template: &[String],
    vars: &BTreeMap<&str, String>,
    cwd: Option<&Path>,
) -> Result<()> {
    let command = launcher::template_command(template, vars, cwd)?;
    validate_message_transport(
        std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(std::ffi::OsStr::as_encoded_bytes),
    )
}

fn launch_worktree(
    checkout: &Path,
    worktree: &Path,
    id: &str,
    branch: &str,
    reuse_only: bool,
) -> Result<WorktreePlan> {
    let plan = select_worktree(checkout, worktree, id, branch)?;
    if reuse_only && matches!(plan, WorktreePlan::Create) {
        return Err(Error::new(
            Code::InvalidState,
            "original issue worktree is no longer registered",
        ));
    }
    Ok(plan)
}

fn sessions_root(session_dir: &Path) -> Result<&Path> {
    session_dir
        .parent()
        .ok_or_else(|| Error::new(Code::InvalidState, "session directory has no parent"))
}

fn check_session_root(session_dir: &Path) -> Result<()> {
    let root = sessions_root(session_dir)?;
    if worktree_identity(root)? != root || (root.exists() && !root.is_dir()) {
        return Err(Error::new(
            Code::InvalidState,
            format!(
                "expected a private installation directory at {}",
                root.display()
            ),
        ));
    }
    Ok(())
}

fn adapter_collision(path: &Path) -> Error {
    Error::new(
        Code::InvalidState,
        format!("refusing to overwrite an existing adapter path for adopted work: {}", path.display()),
    )
    .with_detail("path", json!(path))
    .with_hint("preserve the existing file and configure the harness to generate files under {{ session_dir }}")
}

fn check_adapter_paths(plan: &RunPlan, session: &Path) -> Result<()> {
    for path in plan.execution.files.keys().map(Path::new) {
        // The per-run session directory is created exclusively at launch.
        if path.starts_with(session) {
            continue;
        }
        match std::fs::symlink_metadata(path) {
            Ok(_) => return Err(adapter_collision(path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn write_files(
    plan: &RunPlan,
    paths: &trk_core::context::RunPaths<'_>,
    id: &str,
    branch: Option<&str>,
    base: &str,
    reuse_worktree: bool,
) -> Result<()> {
    let checkout = paths.repository.as_ref().map(|repo| repo.primary);
    if let (Some(checkout), Some(worktree), Some(branch)) =
        (checkout, plan.workspace.worktree.as_deref(), branch)
    {
        let decision = launch_worktree(checkout, worktree, id, branch, reuse_worktree)?;
        ensure_worktree(checkout, worktree, branch, base, decision)?;
    }
    let sessions = sessions_root(&paths.session_dir)?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(sessions)?;
    check_session_root(&paths.session_dir)?;
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&paths.session_dir)?;
    let adopted = plan.issue.get("work_binding").is_some();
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
            // A file (including a symlink) can appear after preflight.
            .create_new(adopted)
            .truncate(false)
            .mode(0o600)
            .open(path)
            .map_err(|error| {
                if adopted && error.kind() == std::io::ErrorKind::AlreadyExists {
                    adapter_collision(path)
                } else {
                    Error::from(error)
                }
            })?;
        if !adopted {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            file.set_len(0)?;
        }
        file.write_all(content.as_bytes())?;
        if checkout.is_some()
            && plan.workspace.cwd != paths.session_dir
            && let Ok(relative) = path.strip_prefix(&plan.workspace.cwd)
        {
            crate::env::git_exclude(
                &plan.workspace.cwd,
                &format!("/{}", relative.to_string_lossy()),
            )?;
        }
    }
    Ok(())
}

/// A bounded selection summary: never serialize rendered prompts or provenance here.
fn receipt(plan: &RunPlan, identity: &Value, status: &str, delivery: &str) -> Value {
    let mut data = json!({
        "issue": plan.issue["id"],
        "repository": plan.issue["repository"],
        "run_id": identity["run_id"],
        "actor": identity["actor"],
        "agent": plan.agent.reference.identity.name,
        "harness": plan.harness.reference.identity.name,
        "routing": {
            "type": plan.issue_type,
            "workflow": plan.workflow.reference.identity.name,
            "landing": plan.landing.as_ref().map(|resource| &resource.reference.identity.name),
            "compute": plan.compute.reference.identity.name,
        },
        "model": plan.model,
        "reasoning": plan.reasoning,
        "workspace": plan.workspace,
        "worktree": plan.workspace.worktree,
        "base": plan.base,
        "session_dir": identity["session_dir"],
        "terminal": identity["terminal"],
        "launcher": identity["launcher"],
        "status": status,
        "briefing_delivery": delivery,
        "warnings": [],
    });
    if let Some(binding) = plan.issue.get("work_binding") {
        data["branch"] = identity["branch"].clone();
        data["work_binding"] = binding.clone();
        data["fresh_verification_required"] = json!(true);
    }
    data
}

#[derive(Default)]
struct Admission<'a> {
    worker: Option<crate::worker::Launch<'a>>,
    selection_query: Option<&'a str>,
    replacement: Option<Replacement<'a>>,
    browser: Option<Browser<'a>>,
}

#[derive(Clone, Copy)]
struct Browser<'a> {
    destination: Option<&'a Destination>,
    approval: Option<(&'a str, &'a BrowserLaunch)>,
}

pub(crate) fn browser_preview(
    env: &Env,
    store: &trk_core::Store,
    request: &Preview,
) -> Result<Value> {
    Browser {
        destination: request.destination.as_ref(),
        approval: None,
    }
    .run(env, store, &request.issue, request.note.as_deref())
}

// Browser approval includes notes and dependencies, not just lifecycle changes.
#[derive(PartialEq, serde::Serialize)]
enum Revision {
    Browser(String),
    Lifecycle(i64),
}

/// A resolver result is valid only for this issue snapshot, including the
/// absence of adopted work. Dispatch still recompiles under the current policy.
pub(crate) struct BrowserLaunch {
    revision: Revision,
    // The binding pins directory identity and resolver bytes. Its original
    // observed_head is historical; carry the head actually validated now.
    adopted: Option<(WorkBinding, String)>,
}

pub(crate) fn browser_launch(
    env: &Env,
    store: &trk_core::Store,
    request: &Launch,
) -> Result<BrowserLaunch> {
    let id = &request.issue;
    let (revision, binding, issue) = store.read(Some(env.actor()?), |c| {
        let issue = trk_app::detail(
            c,
            id,
            With {
                deps: true,
                ..Default::default()
            },
        )?;
        require_ready(&issue)?;
        let revision = Revision::Browser(trk_app::issues::revision(c, &issue)?);
        let binding = c.work_binding(id)?;
        Ok((revision, binding, issue))
    })?;
    let adopted = if let Some(binding) = binding {
        let issue = json!(issue);
        let selected = env.for_issue(&issue)?;
        let env = selected.as_ref().unwrap_or(env);
        let head = crate::adopt::validate_launch(env, &issue, &binding, false, None)?;
        Some((binding, head))
    } else {
        None
    };
    Ok(BrowserLaunch { revision, adopted })
}

impl BrowserLaunch {
    pub(crate) fn dispatch(
        self,
        env: &Env,
        store: &trk_core::Store,
        request: &Launch,
    ) -> Result<Value> {
        Browser {
            destination: Some(&request.destination),
            approval: Some((&request.approval, &self)),
        }
        .run(env, store, &request.issue, request.note.as_deref())
    }
}

impl Browser<'_> {
    fn run(
        self,
        env: &Env,
        store: &trk_core::Store,
        id: &str,
        note: Option<&str>,
    ) -> Result<Value> {
        if ActorId::parse(env.actor()?)?.is_agent() {
            return Err(Error::new(
                Code::NotPermitted,
                "only a paired human can launch browser sessions",
            ));
        }
        let args = RunArgs {
            dry_run: self.approval.is_none(),
            note: note
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned),
            ..Default::default()
        };
        let admission = Admission {
            browser: Some(self),
            ..Default::default()
        };
        let Out::Data(data) = execute(env, store, &args, id, admission)? else {
            unreachable!("browser runs return compact data")
        };
        Ok(data)
    }
}

fn stale_preview() -> Error {
    Error::new(
        Code::StaleIssue,
        "launch preview no longer matches this issue, configuration or destination",
    )
    .with_hint("review a fresh preview before launching")
}

/// Carry the server-generated prospective identity through approval so even
/// scratch paths and identity-dependent harness templates render identically.
/// Hash the loaded sources (including imports), not a second read of the files
/// or a redacted inspection that omits executable values. Restarting the server
/// invalidates outstanding previews, not durable runs or operation receipts.
fn approval(
    env: &Env,
    uuid: &str,
    revision: &Revision,
    plan: &RunPlan,
    identity: &Value,
    launcher: &Launcher,
    reuse: bool,
) -> Result<String> {
    static SERVER: std::sync::LazyLock<Uuid> = std::sync::LazyLock::new(Uuid::new_v4);
    let mut hash = Sha256::new();
    let config = &env.schema2;
    for graph in config.user.iter().chain([&config.project]) {
        for (id, _) in graph.bundles() {
            hash.update(serde_json::to_vec(id)?);
            hash.update(Sha256::digest(graph.source(id).as_bytes()));
        }
    }
    hash.update(serde_json::to_vec(&(
        uuid,
        revision,
        &plan.issue,
        &plan.provenance.manifests,
        &plan.workspace,
        worktree_identity(&plan.workspace.cwd)?,
        reuse,
        &plan.base,
        &plan.execution,
        // Send-mode harnesses don't include the briefing in their argv.
        &plan.briefing,
        &plan.gates,
        identity,
        &launcher.project_session,
    ))?);
    hash.update(SERVER.as_bytes());
    let mut token = format!("{uuid}:");
    data_encoding::HEXLOWER.encode_append(&hash.finalize(), &mut token);
    Ok(token)
}

pub(super) fn run(
    env: &Env,
    read_store: &trk_core::Store,
    args: &RunArgs,
    id: &str,
    worker: Option<crate::worker::Launch<'_>>,
    selection_query: Option<&str>,
    replacement: Option<Replacement<'_>>,
) -> Result<Out> {
    execute(
        env,
        read_store,
        args,
        id,
        Admission {
            worker,
            selection_query,
            replacement,
            browser: None,
        },
    )
}

/// Inputs frozen before compilation. Reuse this exact scope through admission
/// and delivery, even if the invoking checkout differs from the issue checkout.
struct Proposal<'a> {
    env: &'a Env,
    args: &'a RunArgs,
    id: &'a str,
    sponsor: &'a str,
    admission: Admission<'a>,
    revision: Revision,
    launch_id: Uuid,
    uuid: String,
    repository: Option<Repository>,
    paths: RunPaths<'a>,
    binding: Option<WorkBinding>,
    branch: Option<String>,
    base: String,
    binary: PathBuf,
}

struct Prepared {
    actor: String,
    terminal: String,
    plan: RunPlan,
    selected: Option<Launcher>,
}

struct Started {
    launcher: Launcher,
    terminal: String,
    output: String,
    placement: Option<crate::herdr::Placement>,
    vars: BTreeMap<&'static str, String>,
    identity: Value,
    snapshot: Value,
}

fn execute(
    env: &Env,
    read_store: &trk_core::Store,
    args: &RunArgs,
    id: &str,
    admission: Admission<'_>,
) -> Result<Out> {
    let browser = admission.browser;
    let queue_replacement = matches!(&admission.replacement, Some(Replacement::Queue(..)));
    let sponsor = if queue_replacement {
        trk_core::wake::QUEUE_WAKE_ACTOR
    } else {
        env.actor()?
    };
    // Reuse the caller's selection connection (a private copy only for previews).
    // Opening a second source reader can create sidecars before validation;
    // raw snapshot file descriptors can release another Store's POSIX locks.
    // This read transaction ends before compilation, claims or external work.
    let (mut issue, epics, revision, binding, branch) = read_store.read(Some(sponsor), |c| {
        let issue = trk_app::detail(
            c,
            id,
            With {
                deps: true,
                notes: true,
                ..Default::default()
            },
        )?;
        let revision = if browser.is_some() {
            require_ready(&issue)?;
            Revision::Browser(trk_app::issues::revision(c, &issue)?)
        } else {
            Revision::Lifecycle(c.issue_revision(id)?)
        };
        let binding = c.work_binding(id)?;
        let original = admission
            .replacement
            .as_ref()
            .and_then(|r| r.previous().run_id.as_deref());
        let branch = if let Some(binding) = &binding {
            if original.is_some()
                && recorded_branch(c, id, original)?.as_ref() != Some(&binding.branch)
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "replacement would change the original run's branch",
                )
                .with_issue(id)
                .with_hint("inspect the original run and adopted work before retrying"));
            }
            Some(binding.branch.clone())
        } else if issue.repository.is_some() {
            Some(recorded_branch(c, id, original)?.unwrap_or_else(|| issue_branch(id)))
        } else {
            None
        };
        Ok((json!(issue), c.epics(false)?, revision, binding, branch))
    })?;
    let approved = browser.and_then(|request| request.approval);
    if let Some((_, resolved)) = approved
        && (resolved.revision != revision
            || resolved.adopted.as_ref().map(|(binding, _)| binding) != binding.as_ref())
    {
        return Err(stale_preview().with_issue(id));
    }
    let repository = issue
        .get("repository")
        .filter(|v| !v.is_null())
        .map(Repository::deserialize)
        .transpose()?;
    let selected_env = if let Some(repo) = &repository {
        repo.checkout
            .require_available()
            .map_err(|error| error.with_issue(id))?;
        Some(env.for_repository(&repo.checkout)?)
    } else {
        None
    };
    let env = selected_env.as_ref().unwrap_or(env);
    if let Some(binding) = &binding {
        issue["work_binding"] = json!(binding);
    }
    let launch_id = match approved {
        Some((token, _)) => token
            .split_once(':')
            .and_then(|(id, _)| Uuid::parse_str(id).ok())
            .ok_or_else(stale_preview)?,
        None => Uuid::new_v4(),
    };
    let uuid = launch_id.to_string();
    let (paths, base) = launch_workspace(
        env,
        id,
        repository.as_ref().map(|repo| repo.id.as_str()),
        &uuid,
        binding.as_ref(),
    )?;
    check_session_root(&paths.session_dir)?;
    let proposal = Proposal {
        env,
        args,
        id,
        sponsor,
        admission,
        revision,
        launch_id,
        uuid,
        repository,
        paths,
        binding,
        branch,
        base,
        binary: PathBuf::from(trk_bin()),
    };
    let mut prepared = proposal.compile(read_store, &mut issue, &epics)?;
    let validated_head;
    let adopted = if let Some((_, resolved)) = approved {
        resolved
            .adopted
            .as_ref()
            .map(|(binding, head)| (binding, head.as_str()))
    } else if let Some(binding) = &proposal.binding {
        let delivered = match &proposal.admission.replacement {
            Some(Replacement::Queue(_, delivery)) => *delivery,
            _ => None,
        };
        validated_head = crate::adopt::validate_launch(
            env,
            &issue,
            binding,
            proposal.admission.replacement.is_some(),
            delivered,
        )?;
        Some((binding, validated_head.as_str()))
    } else {
        None
    };
    if adopted.is_some() {
        check_adapter_paths(&prepared.plan, &proposal.paths.session_dir)?;
    }
    let (mut identity, reuse_worktree, reuse) = proposal.workspace(&prepared)?;
    if let Some(preview) = proposal.preflight(&mut prepared, &mut identity, reuse)? {
        read_store.read(Some(sponsor), |c| proposal.check_binding(c, &prepared.plan))?;
        return Ok(preview);
    }
    proposal.start(
        prepared,
        identity,
        reuse_worktree,
        adopted,
        issue["title"].as_str().unwrap_or_default(),
    )
}

impl Proposal<'_> {
    fn compile(
        &self,
        read_store: &trk_core::Store,
        issue: &mut Value,
        epics: &[Epic],
    ) -> Result<Prepared> {
        let (env, args, id, uuid) = (self.env, self.args, self.id, self.uuid.as_str());
        let config = &env.schema2;
        let (paths, branch) = (&self.paths, self.branch.as_deref());
        let checkout = paths.repository.as_ref().map(|repo| repo.primary);
        let worktree = paths
            .repository
            .as_ref()
            .map(|repo| repo.worktree.as_path());
        let mut trk_env = env.launch_env(uuid);
        if let Ok(path) = std::env::var("PATH") {
            trk_env.insert("PATH".into(), path);
        }
        let overrides = Overrides {
            agent: args.agent.clone(),
            harness: args.harness.clone(),
            model: args.model.clone(),
            ..Default::default()
        };
        let compiler = config.compiler();
        let mut selection = None;
        let mut compile =
            |issue: &Value, actor: &str, terminal: &str, trk_env: &BTreeMap<String, String>| {
                let input = CompileInput {
                    issue,
                    epics,
                    note: args.note.as_deref(),
                    overrides: overrides.clone(),
                    session: SessionContext {
                        paths,
                        base: &self.base,
                        actor,
                        terminal,
                        trk_bin: &self.binary,
                        trk_env,
                        gate_discovery: Some(crate::gates::current(env, issue, worktree, branch)?),
                    },
                };
                let resources = match &selection {
                    Some(resources) => resources,
                    None => selection.insert(compiler.select(&input)?),
                };
                compiler.render(resources, input)
            };
        // Allocate identity in memory. Even a worker must render and qualify the
        // exact command it will launch before claiming or reserving a slot.
        let preliminary = compile(
            issue,
            "agent:preview:prospective",
            &format!("trk-{id}"),
            &trk_env,
        )?;
        let harness_name = preliminary.harness.reference.identity.name.clone();
        let agent_name = preliminary.agent.reference.identity.name.clone();
        let actor = format!("agent:{harness_name}:{uuid}");
        ActorId::parse(&actor)?;
        let mut decisions = preliminary;
        if let Some(target) = &decisions.workspace.configuration
            && (worktree_identity(target)? != *target
                || (checkout.is_some() && Some(target) == config.user_manifest.as_ref()))
        {
            return Err(Error::new(
                Code::InvalidState,
                format!(
                    "configuration target {} is not isolated to its selected scope",
                    target.display()
                ),
            )
            .with_issue(id));
        }
        let selected = self.route(read_store, &mut decisions)?;
        let defaults = Launcher::default();
        let naming = selected.as_ref().unwrap_or(&defaults);
        let project = checkout
            .and_then(Path::file_name)
            .unwrap_or_default()
            .to_string_lossy();
        let issue_type = issue["type"].as_str().unwrap_or_default();
        let terminal = naming.terminal_name(&[
            ("id", id),
            ("project", &project),
            ("agent", &agent_name),
            ("type", issue_type),
        ]);
        issue["state"] = json!("claimed");
        issue["claim"] = json!({"actor": actor, "agent": agent_name, "worktree": decisions.workspace.worktree, "terminal": selected.as_ref().map(|_| &terminal), "launcher": selected.as_ref().and_then(|launcher| launcher.name.as_deref()), "run_id": uuid, "authority_generation": 1});
        let mut plan = compile(issue, &actor, &terminal, &trk_env)?;
        // Only launcher availability is reusable across identity-dependent renderings.
        for (target, source) in plan.availability.iter_mut().zip(&decisions.availability) {
            if matches!(target.kind, AvailabilityKind::Launcher) {
                target.availability = source.availability.clone();
            }
        }
        for (target, source) in plan.launchers.iter_mut().zip(decisions.launchers) {
            target.availability = source.availability;
        }
        if selected.is_some() {
            qualify_launch(&harness_name, selected.as_ref())?;
        }
        Ok(Prepared {
            actor,
            terminal,
            plan,
            selected,
        })
    }

    fn route(
        &self,
        read_store: &trk_core::Store,
        decisions: &mut RunPlan,
    ) -> Result<Option<Launcher>> {
        let (env, args, id, sponsor) = (self.env, self.args, self.id, self.sponsor);
        let (browser, worker, repository) = (
            self.admission.browser,
            self.admission.worker,
            self.repository.as_ref(),
        );
        let mut selected = match browser {
            Some(request) => request
                .destination
                .map(|destination| launcher::explicit(env, &destination.profile))
                .transpose()?,
            None if !args.dry_run && !args.print && !args.foreground => {
                if let Some(run_id) = self
                    .admission
                    .replacement
                    .as_ref()
                    .and_then(|r| r.previous().run_id.as_deref())
                    && let Some(launcher) = read_store.read(None, |c| {
                        launcher::worker_replacement(
                            env,
                            c,
                            c.run_record(run_id)?,
                            repository.map(|repo| repo.id.as_str()),
                        )
                    })?
                {
                    check_selected_launcher(decisions, &launcher, env.caller.as_ref())?;
                    return Ok(Some(launcher));
                }
                Some(choose_launcher(decisions, env)?)
            }
            None => None,
        };
        let repository_worker = worker.as_ref().filter(|w| {
            w.rex_routing == trk_core::config_v2::settings::WorkerRexRouting::Repository
        });
        if let Some(worker) = repository_worker {
            let issue_profile = selected
                .as_ref()
                .filter(|l| l.is_rex())
                .map(|l| {
                    Ok::<_, Error>((
                        crate::rex::profile_key(env, repository.map(|r| r.id.as_str()), l)?,
                        l.profile.server.as_deref(),
                    ))
                })
                .transpose()?;
            if issue_profile.as_ref().map(|(key, server)| (key, *server))
                != worker
                    .rex_profile
                    .map(|(key, server)| (key, server.as_deref()))
            {
                return Err(Error::new(
                    Code::ConfigInvalid,
                    format!(
                        "issue launcher does not match worker '{}' Rex profile or endpoint",
                        worker.name
                    ),
                )
                .with_hint("use a checkout worker for a checkout-specific Rex profile")
                .with_issue(id));
            }
        }
        if let Some(launcher) = selected
            .as_mut()
            .filter(|l| (browser.is_some() || repository_worker.is_some()) && l.is_rex())
        {
            let name = read_store.read(Some(sponsor), |ctx| {
                crate::rex::project_session_name(ctx, repository)
            })?;
            launcher.project_session = Some(crate::rex::project_session(
                launcher.profile.server.as_deref().unwrap_or_default(),
                name,
            )?);
        }
        Ok(selected)
    }

    fn branch_for(&self, plan: &RunPlan) -> Option<&str> {
        plan.workspace.worktree.as_ref().and(self.branch.as_deref())
    }

    fn check_binding(&self, c: &trk_core::Ctx<'_>, plan: &RunPlan) -> Result<()> {
        if let Revision::Browser(expected) = &self.revision {
            trk_app::issues::checked_issue(c, self.id, expected)?;
        }
        if c.work_binding(self.id)? != self.binding {
            return Err(Error::new(
                Code::StaleIssue,
                "adopted work changed while preparing the launch",
            )
            .with_issue(self.id)
            .with_hint("inspect the new binding and preview the launch again"));
        }
        if let (Some(repository), Some(branch)) = (&self.repository, self.branch_for(plan)) {
            c.check_branch_owner(self.id, &repository.id, branch)?;
        }
        Ok(())
    }

    fn workspace(&self, prepared: &Prepared) -> Result<(Value, bool, bool)> {
        let Prepared {
            actor,
            terminal,
            plan,
            selected,
        } = prepared;
        let (env, id, sponsor) = (self.env, self.id, self.sponsor);
        let replacement = &self.admission.replacement;
        let queue_replacement = matches!(replacement, Some(Replacement::Queue(..)));
        let checkout = self.paths.repository.as_ref().map(|repo| repo.primary);
        if let Some(old) = replacement
            .as_ref()
            .and_then(|r| r.previous().worktree.as_deref())
            && plan
                .workspace
                .worktree
                .as_deref()
                .map(worktree_identity)
                .transpose()?
                != Some(worktree_identity(Path::new(old))?)
        {
            return Err(Error::new(
            Code::InvalidState,
            "replacement launch would use a different worktree",
        )
        .with_issue(id)
        .with_hint(
            "restore the original issue worktree routing before retrying; no worktree was moved",
        ));
        }
        if let Some(binding) = &self.binding
            && (plan.workspace.worktree.as_deref() != Some(Path::new(&binding.worktree))
                || plan.workspace.cwd != Path::new(&binding.worktree)
                || plan.base.as_deref() != Some(binding.base.as_str())
                || self.branch_for(plan) != Some(binding.branch.as_str()))
        {
            return Err(Error::new(
                Code::InvalidState,
                "compiled launch does not match the adopted workspace",
            )
            .with_issue(id)
            .with_hint("review the issue workflow and adopted binding before launching"));
        }
        let reuse_worktree =
            self.binding.is_some() || (queue_replacement && plan.workspace.worktree.is_some());
        if reuse_worktree
            && replacement
                .as_ref()
                .is_some_and(|r| r.previous().worktree.is_none())
        {
            return Err(Error::new(
                Code::InvalidState,
                "replacement launch would introduce a different workspace",
            ));
        }
        let branch = self.branch_for(plan);
        let reuse = if let (Some(checkout), Some(worktree), Some(branch)) =
            (checkout, &plan.workspace.worktree, branch)
        {
            matches!(
                launch_worktree(checkout, worktree, id, branch, reuse_worktree)?,
                WorktreePlan::Reuse
            )
        } else {
            false
        };
        if queue_replacement
            && plan.execution.send_briefing
            && selected
                .as_ref()
                .is_some_and(|l| !l.is_rex() && l.profile.send.as_ref().is_none_or(Vec::is_empty))
        {
            return Err(Error::new(
                Code::ConfigInvalid,
                "replacement launcher cannot deliver the gate briefing",
            ));
        }
        let mut identity = json!({
            "actor": actor, "on_behalf_of": sponsor, "branch": branch,
            "terminal": selected.as_ref().map(|_| terminal),
            "launcher": selected.as_ref().and_then(|launcher| launcher.name.as_deref()),
            "session_dir": self.paths.session_dir, "home": env.loc.home.dir,
        });
        if let Some(launcher) = selected {
            identity["launcher_pin"] = json!(launcher::pin(
                env,
                launcher,
                self.repository.as_ref().map(|repo| repo.id.as_str())
            )?);
            if self.admission.worker.is_some() || self.admission.replacement.is_some() {
                identity["replacement_pin"] = json!(launcher::replacement_pin(launcher)?);
            }
        }
        if branch.is_some() {
            identity["verification"] = json!(crate::gates::verification_pin(env));
        }
        Ok((identity, reuse_worktree, reuse))
    }

    fn validate_browser_message(
        &self,
        plan: &RunPlan,
        launcher: &Launcher,
        actor: &str,
        terminal: &str,
    ) -> Result<()> {
        let Some(note) = self.args.note.as_deref() else {
            return Ok(());
        };
        if note.as_bytes().contains(&0) {
            return Err(trk_core::error::invalid_field(
                "note",
                "launch message contains a NUL byte",
            ));
        }
        let argv = &plan.execution.argv;
        let env = &plan.execution.env;
        let cwd = plan.workspace.cwd.to_string_lossy();
        let title = plan.issue["title"].as_str().unwrap_or_default();
        let briefing = plan
            .execution
            .send_briefing
            .then(|| delivery("briefing", self.sponsor, &plan.briefing));
        let environment = || {
            env.iter()
                .flat_map(|(key, value)| [key.as_bytes(), value.as_bytes()])
        };
        if launcher.is_rex() {
            let bootstrap = super::rex_bootstrap(
                &self.uuid,
                &self.binary.to_string_lossy(),
                self.id,
                actor,
                argv,
            );
            validate_message_transport(
                bootstrap.iter().map(String::as_bytes).chain(environment()),
            )?;
            // Prospective Rex IDs use the same fixed length as the IDs returned at launch.
            let session = format!("session:{}", self.uuid);
            let window = crate::rex::window_request(
                &session,
                &self.uuid,
                &cwd,
                &bootstrap,
                env,
                Some((self.id, title)),
            );
            validate_message_transport([window.to_string().as_bytes()])?;
            if let Some(text) = briefing {
                let block = format!("block:{}", self.uuid);
                let paste = crate::rex::paste_request(&session, &block, &text);
                validate_message_transport([paste.to_string().as_bytes()])?;
            }
            return Ok(());
        }
        validate_message_transport(argv.iter().map(String::as_bytes).chain(environment()))?;
        let shell = shell_command(plan, &self.binary, self.id, actor);
        validate_message_transport([shell.as_bytes()])?;
        if launcher.is_herdr() {
            let serialized = crate::herdr::shell_argv(&shell)?;
            validate_message_transport([serialized.as_bytes(), cwd.as_bytes(), title.as_bytes()])?;
        }
        let mut vars = start_vars(shell, &cwd, title, terminal);
        if let Some(start) = &launcher.profile.start
            && !launcher.is_herdr()
        {
            validate_message_command(start, &vars, launcher.cwd.as_deref())?;
        }
        if let Some(text) = briefing {
            let send = launcher.profile.send.as_deref().ok_or_else(|| {
                trk_core::error::invalid_field(
                    "note",
                    "the selected profile cannot deliver the initial briefing",
                )
            })?;
            vars.insert("text", text);
            validate_message_command(send, &vars, launcher.cwd.as_deref())?;
        }
        Ok(())
    }

    /// Browser authorization must succeed before probing either launcher or harness.
    fn preflight(
        &self,
        prepared: &mut Prepared,
        identity: &mut Value,
        reuse: bool,
    ) -> Result<Option<Out>> {
        let (env, args, id, browser) = (self.env, self.args, self.id, self.admission.browser);
        let Prepared {
            selected,
            plan,
            actor,
            terminal,
        } = prepared;
        if let Some(request) = browser {
            let token = selected
                .as_ref()
                .map(|launcher| {
                    approval(
                        env,
                        &self.uuid,
                        &self.revision,
                        plan,
                        identity,
                        launcher,
                        reuse,
                    )
                })
                .transpose()?;
            if !args.dry_run && request.approval.map(|(token, _)| token) != token.as_deref() {
                return Err(stale_preview().with_issue(id));
            }
            if let Some(launcher) = selected.as_ref() {
                self.validate_browser_message(plan, launcher, actor, terminal)?;
            }
            if args.dry_run {
                let mut data = receipt(plan, identity, "preview", "not_started");
                data["manifests"] = json!(plan.provenance.manifests);
                data["profiles"] = Value::Array(
                plan.launchers
                    .iter()
                    .map(|candidate| {
                        json!({
                            "name": candidate.name,
                            "rex": matches!(candidate.profile.driver, Some(trk_core::config_v2::settings::LauncherDriver::Rex)),
                        })
                    })
                    .collect(),
            );
                if let Some(token) = token {
                    data["destination"] = json!(request.destination);
                    data["approval"] = json!(token);
                    if let Some(session) =
                        selected.as_ref().and_then(|l| l.project_session.as_ref())
                    {
                        data["rex_session"] =
                            json!({"name": session.name, "decision": session.decision()});
                    }
                }
                return Ok(Some(Out::Data(data)));
            }
            // Do not let an unapproved launch run even a configured availability
            // probe. Unlike the CLI, an unavailable selection never falls through.
            let launcher = selected.as_ref().ok_or_else(stale_preview)?;
            check_selected_launcher(plan, launcher, None)?;
        }
        if args.dry_run {
            let data = if args.full {
                let mut snapshot = plan.inspection();
                snapshot["identity"] = identity.take();
                snapshot
            } else {
                let mut data = receipt(plan, identity, "preview", "not_started");
                data["manifests"] = json!(plan.provenance.manifests);
                data
            };
            return Ok(Some(Out::Text(crate::render::kv(&data, 0), data)));
        }
        if !args.print {
            let available = harness::executable(
                &plan.execution.argv[0],
                plan.execution.env.get("PATH").map(std::ffi::OsStr::new),
                &plan.workspace.cwd,
            );
            plan.availability[0].availability = if available {
                Availability::Available
            } else {
                Availability::Unavailable
            };
            if !available {
                if browser.is_some() {
                    return Err(Error::new(
                        Code::ConfigInvalid,
                        "selected harness is not executable on the launch PATH",
                    ));
                }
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
        if let Some(repo) = &self.repository {
            repo.checkout
                .check_metadata()
                .map_err(|error| error.with_issue(id))?;
        }
        Ok(None)
    }

    fn reservation(&self) -> Option<&trk_core::execution::Execution> {
        self.admission.replacement.as_ref().map(|r| match r {
            Replacement::Queue(request, _) => request.execution,
            Replacement::Human { execution, .. } => *execution,
        })
    }

    fn start(
        &self,
        prepared: Prepared,
        mut identity: Value,
        reuse_worktree: bool,
        adopted: Option<(&WorkBinding, &str)>,
        title: &str,
    ) -> Result<Out> {
        let (env, args, id) = (self.env, self.args, self.id);
        let Prepared {
            actor,
            terminal,
            plan,
            selected,
        } = prepared;
        let session_dir = &self.paths.session_dir;
        let harness_name = &plan.harness.reference.identity.name;
        identity["run_id"] = json!(self.uuid);
        let mut snapshot = plan.inspection();
        snapshot["identity"] = identity.clone();
        snapshot["run_id"] = json!(self.uuid);
        let mut store = launch_store(env, self.admission.browser.is_some())?;
        if self.admission.worker.is_some() || self.admission.replacement.is_some() {
            // Both reservation and the irreversible launching boundary must
            // survive power loss before an external launcher can observe the run.
            store.conn().pragma_update(None, "synchronous", "FULL")?;
        }
        if let Some((binding, head)) = adopted {
            crate::adopt::recheck_launch(
                env,
                self.repository.as_ref().ok_or_else(stale_preview)?,
                &plan.gates,
                binding,
                head,
                self.admission.replacement.is_some(),
            )
            .map_err(|error| {
                if self.admission.browser.is_some() {
                    stale_preview().with_issue(id)
                } else {
                    error.with_issue(id)
                }
            })?;
        }
        let (run, attempt) = self.reserve(
            &mut store,
            &actor,
            &terminal,
            &plan,
            selected.as_ref(),
            &snapshot,
        )?;
        let undo = |store: &mut trk_core::Store, reason: &str| {
            let _ = store.write(&actor, false, |c| {
                c.run_launch_failed(&run.id, reason)?;
                if original_admission(c, &run)? {
                    c.release_claim(id, false, Some(reason))?;
                }
                Ok(())
            });
        };
        write_files(
            &plan,
            &self.paths,
            id,
            self.branch_for(&plan),
            &self.base,
            reuse_worktree,
        )
        .and_then(|()| {
            // Admission records intent, not proof that creation succeeded. Pin
            // actual directories before any launcher or harness can use them.
            let resources = trk_core::run::RunResources::capture(&run, session_dir)?;
            store.write(&actor, false, |c| c.record_resources(&resources))
        })
        .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
        if args.print {
            let data = if args.full {
                snapshot
            } else {
                receipt(&plan, &identity, "prepared", "not_started")
            };
            return Ok(Out::Text(crate::render::kv(&data, 0), data));
        }
        if args.foreground {
            let shell = shell_command(&plan, &self.binary, id, &actor);
            store.write(&actor, false, |c| c.run_phase(&run.id, "launching"))?;
            let status = foreground_status(&shell)
                .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
            store.write(&actor, false, |c| c.run_session_ended())?;
            let mut data = receipt(&plan, &identity, "exited", "harness_invocation");
            data["exit_code"] = json!(status.code());
            if args.full {
                data = json!({"issue": id, "actor": actor, "run_id": run.id, "exit_code": status.code(), "plan": snapshot});
            }
            return Ok(Out::Text(format!("{harness_name} exited ({status})"), data));
        }
        let launcher = selected
            .ok_or_else(|| Error::new(Code::ConfigInvalid, "background launch needs a launcher"))?;
        let mut started = Started {
            launcher,
            terminal,
            snapshot,
            identity,
            output: String::new(),
            placement: None,
            vars: BTreeMap::new(),
        };
        self.background(
            &mut store,
            &run,
            attempt.as_ref(),
            &plan,
            &mut started,
            title,
        )?;
        self.report(&mut store, &run, &plan, started)
    }

    fn reserve(
        &self,
        store: &mut trk_core::Store,
        actor: &str,
        terminal: &str,
        plan: &RunPlan,
        selected: Option<&Launcher>,
        snapshot: &Value,
    ) -> Result<(RunRecord, Option<WorkerAttempt>)> {
        let (id, sponsor, launch_id) = (self.id, self.sponsor, self.launch_id);
        let (worker, selection_query) = (self.admission.worker, self.admission.selection_query);
        let reservation = self.reservation();
        let claim_opts = ClaimOpts {
            lease: None,
            worktree: plan
                .workspace
                .worktree
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned()),
            host: hostname().map(str::to_owned),
            agent: Some(plan.agent.reference.identity.name.clone()),
            terminal: selected
                .filter(|l| !l.is_rex())
                .map(|_| terminal.to_owned()),
            launcher: selected.and_then(|launcher| launcher.name.clone()),
            force: false,
            on_behalf_of: Some(sponsor.to_owned()),
        };
        let mut attempt = None;
        let run = store.write(actor, false, |c| {
            crate::query::revalidate(c, id, selection_query)?;
            self.check_binding(c, plan)?;
            let current = c.issue(id)?;
            if let Revision::Lifecycle(revision) = self.revision
                && current.state == State::Open
                && c.issue_revision(id)? != revision
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "issue changed while preparing the launch",
                )
                .with_issue(id)
                .with_hint("inspect the changed issue and retry the launch"));
            }
            c.launch_id = Some(launch_id);
            if current.repository_id.as_deref()
                != self.repository.as_ref().map(|repo| repo.id.as_str())
                || match &self.repository {
                    Some(repo) => c.repository(&repo.id)?.checkout != repo.checkout,
                    None => false,
                }
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "repository changed while preparing the launch",
                )
                .with_issue(id)
                .with_hint("inspect the current association and retry the launch"));
            }
            if let Some(session) = selected.and_then(|l| l.project_session.as_ref())
                && crate::rex::project_session_name(c, self.repository.as_ref())? != session.name
            {
                return Err(stale_preview().with_issue(id));
            }
            if let Some(crate::worker::Launch {
                name,
                slots,
                supervised,
                ..
            }) = worker
            {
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
            } else if let Some(replacement) = &self.admission.replacement {
                let note = self.args.note.as_deref().ok_or_else(|| {
                    Error::new(Code::InvalidState, "replacement briefing is missing")
                })?;
                match replacement {
                    Replacement::Human {
                        execution,
                        previous,
                        wait_id,
                        revision,
                    } => {
                        execution.require_current(c)?;
                        execution.phase(c, "replacing", None)?;
                        attempt =
                            c.claim_replacing_wait(previous, wait_id, *revision, note, claim_opts)?;
                    }
                    Replacement::Queue(request, _) => {
                        attempt = c.claim_replacing_gate_wait(request, note, claim_opts)?;
                    }
                }
            } else {
                c.claim(id, claim_opts)?;
            }
            let claim = c.active_claim(id)?.ok_or_else(|| {
                Error::new(Code::InvalidState, "launch did not establish a claim")
            })?;
            if let Some(execution) = reservation {
                execution.phase(c, "replacing", Some(claim.id))?;
            }
            let run = c.prepare_run(
                claim.id,
                RunOpts {
                    branch: self.branch_for(plan).map(str::to_owned),
                    launch_intent: Some(uuid::Uuid::new_v4().to_string()),
                },
            )?;
            // Append-only, claim-linked snapshot survives later config edits and session GC.
            c.event(
                Some(id),
                "set",
                json!({"claim": claim.id, "launch_plan": snapshot}),
            )?;
            Ok(run)
        })?;
        Ok((run, attempt))
    }

    fn background(
        &self,
        store: &mut trk_core::Store,
        run: &RunRecord,
        attempt: Option<&WorkerAttempt>,
        plan: &RunPlan,
        started: &mut Started,
        title: &str,
    ) -> Result<()> {
        let (env, id, actor) = (self.env, self.id, run.actor.as_str());
        let (worker, reservation) = (self.admission.worker, self.reservation());
        let (launcher, vars) = (&started.launcher, &mut started.vars);
        if !store.write(actor, false, |c| {
            if let Some(execution) = reservation {
                execution.delivery(c, None)?;
            }
            if !original_admission(c, run)? {
                return Ok(false);
            }
            if let Some(crate::worker::Launch {
                name,
                supervised: true,
                ..
            }) = worker
                && !c.worker_setting(name)?.enabled
            {
                c.release_claim(id, false, Some("worker stopped before launch"))?;
                return Ok(false);
            }
            if let Some(attempt) = attempt {
                c.begin_worker_launch(&attempt.id)
            } else {
                c.run_phase(&run.id, "launching")
            }
        })? {
            return Err(
                Error::new(Code::InvalidState, "worker attempt ended before launch").with_issue(id),
            );
        }
        if launcher.is_rex() {
            started.terminal = super::rex_start(
                env,
                store,
                run,
                launcher,
                &plan.workspace.cwd,
                RexInput {
                    argv: &plan.execution.argv,
                    environment: &plan.execution.env,
                },
            )?;
            return Ok(());
        }
        let cwd = plan.workspace.cwd.to_string_lossy();
        let shell = shell_command(plan, &self.binary, id, actor);
        let herdr = launcher.is_herdr();
        if herdr {
            let (address, placement) = match crate::herdr::start(
                title,
                &cwd,
                &shell,
                self.paths.repository.is_some()
                    && matches!(
                        plan.workspace.kind,
                        Workspace::ProjectRoot
                            | Workspace::RepositoryOrSession
                            | Workspace::TrackerConfiguration
                    ),
                &self.paths.session_dir,
            ) {
                Ok(result) => result,
                Err(failure) => {
                    return Err(super::herdr_launch_error(store, actor, run, failure)?);
                }
            };
            started.terminal = address;
            started.placement = Some(placement);
        }
        if !herdr || plan.execution.send_briefing {
            *vars = start_vars(shell, &cwd, title, &started.terminal);
        }
        if !herdr {
            let output = match launcher::capture(
                launcher.profile.start.as_deref().ok_or_else(|| {
                    Error::new(Code::ConfigInvalid, "launcher has no start operation")
                })?,
                vars,
                launcher.cwd.as_deref(),
            ) {
                Ok(output) if output.success => output,
                result => {
                    let reason = match result {
                        Ok(output) => output.text,
                        Err(error) => error.to_string(),
                    };
                    let _ = store.write(actor, false, |c| c.run_launch_failed(&run.id, &reason));
                    return Err(Error::new(
                    Code::Internal,
                    format!("launcher start failed: {reason}"),
                )
                .with_issue(id)
                .with_hint("claim and any worker slot retained: launch ownership is uncertain; inspect the launcher, then release the claim only after confirming no session started"));
                }
            };
            if let Some(address) = launcher
            .start_address(&output.stdout)
            .map_err(|error| {
                let _ = store.write(actor, false, |c| {
                    c.run_launch_failed(&run.id, &error.to_string())
                });
                error.with_issue(id).with_hint(
                    "claim and any worker slot retained to avoid a duplicate launch; inspect the launcher before releasing the claim",
                )
            })?
        {
            started.terminal = address;
        }
            started.output = output.text;
        }
        store.write(actor, false, |c| {
            if let Some(attempt) = attempt {
                c.finish_worker_launch(&attempt.id, &started.terminal)?;
            } else if original_admission(c, run)? {
                c.bind_terminal(id, &started.terminal)?;
                c.run_phase(&run.id, "started")?;
            }
            Ok(())
        })
    }

    fn report(
        &self,
        store: &mut trk_core::Store,
        run: &RunRecord,
        plan: &RunPlan,
        started: Started,
    ) -> Result<Out> {
        let Started {
            launcher,
            terminal,
            mut vars,
            output,
            placement,
            mut identity,
            snapshot,
        } = started;
        let (env, id, sponsor, actor) = (self.env, self.id, self.sponsor, run.actor.as_str());
        let reservation = self.reservation();
        let browser = self.admission.browser;
        let mut warnings = Vec::new();
        let mut sent = false;
        if launcher.is_rex() && plan.execution.send_briefing {
            std::thread::sleep(Duration::from_secs(launcher.send_delay.unwrap_or(5)));
            if let Some(execution) = reservation {
                store.read(None, |c| execution.delivery(c, None))?;
            }
            let record = store.read(None, |c| c.rex_run(&run.id))?.ok_or_else(|| {
                Error::new(Code::InvalidState, "started Rex run has no registration")
            })?;
            match crate::rex::send(&record, &delivery("briefing", sponsor, &plan.briefing)) {
                Ok(()) => sent = true,
                Err(error) => {
                    eprintln!("warning: sending the briefing failed: {error}");
                    warnings.push(format!("sending the briefing failed: {error}"));
                }
            }
        }
        if !launcher.is_rex()
            && plan.execution.send_briefing
            && let Some(send) = &launcher.profile.send
        {
            vars.insert("name", terminal.clone());
            std::thread::sleep(Duration::from_secs(launcher.send_delay.unwrap_or(5)));
            vars.insert("text", delivery("briefing", sponsor, &plan.briefing));
            let (ok, output) = match send_with_retry(
                send,
                &vars,
                launcher.send_retries,
                launcher.send_retry_delay,
                launcher.cwd.as_deref(),
                reservation.map(|execution| (env, execution)),
            ) {
                Ok(result) => result,
                // A replacement already started. Report its identity even when
                // instructions could not be delivered, so it is not retried.
                Err(error) if self.admission.replacement.is_some() || browser.is_some() => {
                    (false, error.to_string())
                }
                Err(error) => return Err(error),
            };
            if !ok {
                eprintln!("warning: sending the briefing failed: {output}");
                warnings.push(format!("sending the briefing failed: {output}"));
            }
            sent = ok;
        }
        // Keep potentially large launcher diagnostics recoverable without echoing them
        // in every caller's receipt. Match the plan's environment-value redaction.
        let mut diagnostics =
            json!({"launcher_output": output, "briefing_sent": sent, "warnings": warnings})
                .to_string();
        let mut secrets: Vec<_> = plan.execution.env.values().collect();
        for integration in plan.integrations.values() {
            match integration {
                trk_core::config_v2::Integration::Stdio { env, .. } => secrets.extend(env.values()),
                trk_core::config_v2::Integration::Http { headers, .. } => {
                    secrets.extend(headers.values());
                }
            }
        }
        secrets.retain(|value| !value.is_empty());
        secrets.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
        for secret in secrets {
            let encoded = serde_json::to_string(secret)?;
            diagnostics = diagnostics.replace(&encoded[1..encoded.len() - 1], "[redacted]");
        }
        let mut diagnostics: Value = serde_json::from_str(&diagnostics)?;
        diagnostics["run_id"] = json!(run.id);
        store.write(actor, false, |c| {
            c.event(Some(id), "set", json!({"launch_delivery": diagnostics}))?;
            Ok(())
        })?;
        identity["terminal"] = json!(terminal);
        identity["launcher"] = json!(launcher.name);
        let delivery = if !plan.execution.send_briefing {
            "harness_invocation"
        } else if sent {
            "launcher_delivered"
        } else {
            "not_delivered"
        };
        let mut data = receipt(plan, &identity, "started", delivery);
        data["briefing_sent"] = json!(sent);
        data["placement"] = json!(placement);
        data["warnings"] = diagnostics["warnings"].clone();
        data["diagnostics"] = json!({"command": format!("trk log {id} --json")});
        if browser.is_some() {
            return Ok(Out::Data(data));
        }
        let (agent_name, harness_name) = (
            &plan.agent.reference.identity.name,
            &plan.harness.reference.identity.name,
        );
        let session_dir = &self.paths.session_dir;
        let cwd = plan.workspace.cwd.display();
        if self.args.full {
            data = json!({"issue": id, "run_id": run.id, "agent": agent_name, "harness": harness_name, "actor": actor, "terminal": terminal, "worktree": plan.workspace.worktree, "session_dir": session_dir, "launcher": launcher.name, "launcher_output": output, "briefing_sent": sent, "placement": placement, "warnings": warnings, "plan": snapshot});
        }
        let mut text = format!(
            "Started {agent_name} ({harness_name}) on {id} in terminal {terminal}\n  cwd {cwd}"
        );
        if let Some(binding) = &self.binding {
            let _ = write!(
                text,
                "\n  Adopted {}:{} → {}:{} (revision {})",
                binding.source_repository,
                binding.branch,
                binding.destination_repository,
                binding.base,
                binding.revision
            );
            if let Some(target) = &binding.target {
                let _ = write!(text, "\n  {} {}", target.label, target.reference);
            }
            text.push_str("\n  Fresh verification required.");
        }
        Ok(Out::Text(text, data))
    }
}
