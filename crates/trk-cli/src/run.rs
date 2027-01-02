//! `trk run` and friends: launcher profiles and persistent sessions.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

use serde_json::{Value, json};
use trk_agent::harness;
use trk_core::error::{Code, Error, Result};
use trk_core::execution::Execution;
use trk_core::model::{ActorId, Claim, State};
use trk_core::ops::ClaimOpts;
use trk_core::run::RunOpts;
use trk_core::system::hostname;
use trk_core::view::{ClaimView, IssueView, RunView, With};
use trk_core::wake::{WakeDisposition, WakeStatus};

use crate::env::{Env, git};
use crate::render::Out;

use crate::launcher::{self, Launcher, run_template};

mod schema2;

pub(crate) use schema2::{browser_launch, browser_preview};

/// Check the launch-time admission inside the transaction that will mutate it.
fn original_admission(c: &trk_core::Ctx<'_>, run: &trk_core::run::RunRecord) -> Result<bool> {
    let current = c.run_record(&run.id)?;
    Ok(current.ended_at.is_none()
        && current.authority_generation == run.authority_generation
        && c.active_claim(&run.issue_id)?.is_some_and(|claim| {
            claim.actor == run.actor
                && claim.run_id.as_deref() == Some(run.id.as_str())
                && claim.authority_generation == Some(run.authority_generation)
        }))
}

/// Release only the exact admission proven not to have reached creation.
fn herdr_launch_error(
    store: &mut trk_core::Store,
    actor: &str,
    run: &trk_core::run::RunRecord,
    failure: crate::herdr::LaunchFailure,
) -> Result<Error> {
    let (not_launched, reason) = match failure {
        crate::herdr::LaunchFailure::NotLaunched(reason) => (true, reason),
        crate::herdr::LaunchFailure::Unconfirmed(reason) => (false, reason),
    };
    let classification = if not_launched {
        "not launched"
    } else {
        "unconfirmed"
    };
    let message = format!("Herdr launch {classification} (run {}): {reason}", run.id);
    let released = store.write(actor, false, |c| {
        c.run_launch_failed(&run.id, &message)?;
        if not_launched && original_admission(c, run)? {
            c.release_claim(&run.issue_id, false, Some(&message))?;
            return Ok(true);
        }
        Ok(false)
    })?;
    let hint = if released {
        format!(
            "no creation request was sent; this run's claim and worker reservation were released. Fix the preflight error, then retry trk run {}",
            run.issue_id
        )
    } else if not_launched {
        "no creation request was sent; this admission no longer owns the current claim; newer authority was preserved".into()
    } else {
        format!(
            "claim and any worker slot retained to prevent duplicate launch; do not retry. Inspect trk show {} --with runs,claims --json, trk sessions --json, herdr-app ls and hc ls --json; reconcile the recorded run {} with the launcher before asking its current owner to release only if no session started",
            run.issue_id, run.id
        )
    };
    Ok(Error::new(Code::Internal, message)
        .with_issue(run.issue_id.as_str())
        .with_detail("run_id", run.id.as_str())
        .with_detail(
            "launch_outcome",
            if not_launched {
                "not_launched"
            } else {
                "unconfirmed"
            },
        )
        .with_hint(hint))
}

fn rex_bootstrap(
    run_id: &str,
    binary: &str,
    issue: &str,
    actor: &str,
    argv: &[String],
) -> Vec<String> {
    let mut bootstrap = vec![
        "env".into(),
        "-u".into(),
        "TRK_RUN_ID".into(),
        "-u".into(),
        "TRK_AUTHORITY_GENERATION".into(),
        "-u".into(),
        crate::server::drain::CONTINUATION_ENV.into(),
        "-u".into(),
        crate::server::drain::STOP_ANCESTRY_ENV.into(),
    ];
    if let Some(guard) = crate::server::drain::stop_ancestry() {
        bootstrap.push(format!(
            "{}={guard}",
            crate::server::drain::STOP_ANCESTRY_ENV
        ));
    }
    bootstrap.extend([
        format!("TRK_RUN_ID={run_id}"),
        binary.to_owned(),
        "session".into(),
        "supervise".into(),
        "--issue".into(),
        issue.to_owned(),
        "--actor".into(),
        actor.to_owned(),
        "--".into(),
    ]);
    bootstrap.extend_from_slice(argv);
    bootstrap
}

/// Rex owns the terminal; native harnesses keep their compiled CLI contracts.
fn rex_start(
    env: &Env,
    store: &mut trk_core::Store,
    run: &trk_core::run::RunRecord,
    launcher: &Launcher,
    cwd: &Path,
    input: RexInput<'_>,
) -> Result<String> {
    let bootstrap = rex_bootstrap(
        run.id.as_str(),
        &trk_bin(),
        run.issue_id.as_str(),
        &run.actor,
        input.argv,
    );
    match crate::rex::start(
        env,
        store,
        run,
        launcher,
        cwd,
        &bootstrap,
        input.environment,
    ) {
        Ok(block) => Ok(block),
        Err(failure) => {
            let message = format!(
                "Rex launch {} (run {}): {}",
                if failure.uncertain {
                    "unconfirmed"
                } else {
                    "not launched"
                },
                run.id,
                failure.error
            );
            let released = store.write(&run.actor, false, |c| {
                c.run_launch_failed(&run.id, &message)?;
                if !failure.uncertain && original_admission(c, run)? {
                    c.release_claim(&run.issue_id, false, Some(&message))?;
                    return Ok(true);
                }
                Ok(false)
            })?;
            Err(failure.error.with_issue(run.issue_id.as_str())
                .with_detail("run_id", run.id.as_str())
                .with_detail("launch_outcome", if failure.uncertain { "unconfirmed" } else { "not_launched" })
                .with_hint(if released {
                    "No harness started; this admission was released. Correct the preflight failure before retrying.".to_owned()
                } else {
                    format!("Launch remains uncertain; do not retry. Inspect `trk show {} --with runs,claims --json` and the pinned Rex block before releasing this admission.", run.issue_id)
                }))
        }
    }
}

#[derive(Clone, Copy)]
struct RexInput<'a> {
    argv: &'a [String],
    environment: &'a BTreeMap<String, String>,
}

fn unsupported_rex_harness() -> Error {
    Error::new(Code::NotPermitted, "unsupported Rex harness; pi-host has been removed")
        .with_hint("Select native omp, claude, codex or pi for a new Rex managed run. Historical pi-host runs cannot receive instructions or be redirected to another harness; inspect their history and explicitly start a new run. Other launchers and defaults are unchanged.")
}

fn qualify_launch(harness: &str, launcher: Option<&Launcher>) -> Result<()> {
    let rex = launcher.is_some_and(Launcher::is_rex);
    if rex && !matches!(harness, "omp" | "claude" | "claude-code" | "codex" | "pi") {
        return Err(unsupported_rex_harness());
    }
    Ok(())
}

/// Terminal deliveries are machine-originated even when a human invokes the CLI.
fn delivery(source: &str, actor: &str, text: &str) -> String {
    format!("[trk-delivery source={source} actor={actor:?}]\n{text}\n[/trk-delivery]")
}

/// A launcher can outlive the sending CLI. Persist its group before allowing
/// it to deliver any instructions, even on a configured retry.
fn send_command(env: &Env, execution: &Execution, command: &Command) -> Result<(bool, String)> {
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;

    let mut barrier = Command::new("/bin/sh");
    barrier
        .args([
            "-c",
            "IFS= read -r token && [ \"$token\" = run ] || exit 125; exec \"$@\" </dev/null",
            "trk-delivery",
        ])
        .arg(command.get_program())
        .args(command.get_args())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    if let Some(cwd) = command.get_current_dir() {
        barrier.current_dir(cwd);
    }
    for (key, value) in command.get_envs() {
        if let Some(value) = value {
            barrier.env(key, value);
        } else {
            barrier.env_remove(key);
        }
    }
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let actor = env.actor()?;
    let mut child = barrier.spawn()?;
    let pid = i64::from(child.id());
    let mut authorize = || {
        let identity = trk_core::system::process_identity(pid)
            .ok_or_else(|| Error::new(Code::Busy, "cannot establish delivery process birth"))?;
        store.write(actor, false, |c| execution.delivery(c, Some(&identity)))
    };
    let authorized = authorize().and_then(|()| {
        child
            .stdin
            .take()
            .ok_or_else(|| Error::new(Code::Internal, "delivery barrier has no input pipe"))?
            .write_all(b"run\n")?;
        Ok(())
    });
    // Closing stdin on refusal makes the barrier exit without executing argv.
    let output = child.wait_with_output()?;
    if crate::check::group_alive(pid) {
        return Err(Error::new(
            Code::Busy,
            "delivery process group is still active",
        ));
    }
    store.write(actor, false, |c| execution.child_stopped(c, pid))?;
    authorized?;
    let output = launcher::captured(&output);
    Ok((output.success, output.text))
}

/// A session that is still starting may refuse input.
fn send_with_retry(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    retries: Option<u64>,
    retry_delay: Option<u64>,
    cwd: Option<&Path>,
    reservation: Option<(&Env, &Execution)>,
) -> Result<(bool, String)> {
    let mut last = (false, String::new());
    let delay = std::time::Duration::from_secs(retry_delay.unwrap_or(3));
    for attempt in 0..retries.unwrap_or(10).max(1) {
        if attempt > 0 {
            std::thread::sleep(delay);
        }
        last = match reservation {
            Some((env, execution)) => send_command(
                env,
                execution,
                &launcher::template_command(tmpl, vars, cwd)?,
            )?,
            None => run_template(tmpl, vars, false, cwd)?,
        };
        if last.0 {
            break;
        }
    }
    Ok(last)
}

#[allow(
    clippy::struct_excessive_bools,
    reason = "mirror the CLI flags before validating launch combinations"
)]
#[derive(Default)]
pub(crate) struct RunArgs {
    pub id: Option<String>,
    pub note: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub agent: Option<String>,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub foreground: bool,
    pub print: bool,
    pub dry_run: bool,
    pub full: bool,
}

enum Replacement<'a> {
    Human {
        execution: &'a trk_core::execution::Execution,
        previous: &'a Claim,
        wait_id: &'a str,
        revision: i64,
    },
    Queue(
        trk_core::ops::GateReplacement<'a>,
        Option<crate::check::Delivery<'a>>,
    ),
}

impl Replacement<'_> {
    fn previous(&self) -> &Claim {
        match self {
            Self::Human { previous, .. } => previous,
            Self::Queue(request, _) => request.previous,
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum WorktreePlan {
    Create,
    Reuse,
}

fn worktree_git(checkout: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = crate::env::git_command(checkout).args(args).output()?;
    if !out.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            format!(
                "git {} failed: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(out.stdout)
}

/// Resolve aliases even when the configured target has not been created yet.
fn worktree_identity(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|parent| *parent != path)
                .ok_or_else(|| std::io::Error::other("worktree has no resolvable parent"))?;
            let parent = worktree_identity(parent)?;
            match path.components().next_back() {
                Some(std::path::Component::Normal(name)) => Ok(parent.join(name)),
                Some(std::path::Component::ParentDir) => Ok(parent
                    .parent()
                    .ok_or_else(|| std::io::Error::other("worktree has no parent"))?
                    .to_path_buf()),
                _ => Err(error),
            }
        }
        Err(error) => Err(error),
    }
}

fn worktree_git_path(checkout: &Path, flag: &str) -> Result<PathBuf> {
    let out = worktree_git(checkout, &["rev-parse", "--path-format=absolute", flag])?;
    let path = out.strip_suffix(b"\n").unwrap_or(&out);
    Ok(std::fs::canonicalize(Path::new(OsStr::from_bytes(path)))?)
}

pub(crate) fn issue_branch(id: &str) -> String {
    format!("trk/{id}")
}

pub(crate) fn issue_branch_binding(
    c: &trk_core::Ctx<'_>,
    id: &str,
    run: Option<&str>,
) -> Result<Option<String>> {
    // Only prospective work follows an adoption. A recorded run never does.
    if run.is_none()
        && let Some(binding) = c.work_binding(id)?
    {
        return Ok(Some(binding.branch));
    }
    recorded_branch(c, id, run)
}

fn recorded_branch(c: &trk_core::Ctx<'_>, id: &str, run: Option<&str>) -> Result<Option<String>> {
    use rusqlite::OptionalExtension;
    // Preserve native branch bindings. Imported names are historical evidence,
    // never authority to adopt a checkout or select a landing target.
    Ok(c.conn
        .query_row(
            "SELECT branch FROM run WHERE issue_id = ?1 AND branch IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.run_id=run.id)
         AND (?2 IS NULL OR id = ?2) ORDER BY created_at DESC, rowid DESC LIMIT 1",
            rusqlite::params![id, run],
            |row| row.get(0),
        )
        .optional()?)
}

/// Session files still belong to the new run. Only the prospective issue
/// worktree and its launch directory come from the published binding.
pub(crate) fn launch_workspace<'a>(
    env: &'a Env,
    id: &str,
    repository: Option<&str>,
    session: &str,
    binding: Option<&trk_core::adoption::WorkBinding>,
) -> Result<(trk_core::context::RunPaths<'a>, String)> {
    let mut paths = env.loc.run_paths(&env.schema2, id, repository, session)?;
    let Some(binding) = binding else {
        return Ok((paths, env.base()));
    };
    let repo = paths
        .repository
        .as_mut()
        .filter(|_| repository == Some(binding.repository_id.as_str()))
        .ok_or_else(|| {
            Error::new(
                Code::InvalidState,
                "adopted work belongs to a different repository",
            )
            .with_issue(id)
            .with_hint("inspect the issue's repository and adopted work before retrying")
        })?;
    repo.worktree = PathBuf::from(&binding.worktree);
    repo.cwd.clone_from(&repo.worktree);
    Ok((paths, binding.base.clone()))
}

/// Preview and launch share this read-only decision; no checkout is adopted.
pub(crate) fn select_worktree(
    checkout: &Path,
    path: &Path,
    id: &str,
    branch: &str,
) -> Result<WorktreePlan> {
    struct Registration<'a> {
        path: PathBuf,
        branch: Option<&'a [u8]>,
        prunable: bool,
    }
    let expected = worktree_identity(path)?;
    let list = worktree_git(checkout, &["worktree", "list", "--porcelain", "-z"])?;
    let mut registrations: Vec<Registration<'_>> = Vec::new();
    for field in list.split(|byte| *byte == 0) {
        if let Some(path) = field.strip_prefix(b"worktree ") {
            registrations.push(Registration {
                path: PathBuf::from(OsStr::from_bytes(path)),
                branch: None,
                prunable: false,
            });
        } else if let Some(entry) = registrations.last_mut() {
            if let Some(branch) = field.strip_prefix(b"branch ") {
                entry.branch = Some(branch);
            } else if field == b"prunable" || field.starts_with(b"prunable ") {
                entry.prunable = true;
            }
        }
    }
    let conflict = |message: String, hint: &str| {
        Error::new(
            Code::InvalidState,
            format!(
                "worktree conflict for {branch}: expected {}; {message}",
                path.display()
            ),
        )
        .with_issue(id)
        .with_detail("expected_path", json!(path))
        .with_hint(hint)
    };
    let branch_ref = format!("refs/heads/{branch}");
    let mut matching = None;
    for (index, entry) in registrations.iter().enumerate() {
        let identity = worktree_identity(&entry.path)?;
        if index == 0 && identity == expected {
            return Err(conflict(
                format!(
                    "{} is the primary checkout, not an issue worktree",
                    entry.path.display()
                ),
                "choose a dedicated [run].worktrees directory; the primary checkout must not be reused or moved",
            ));
        }
        if entry.branch == Some(branch_ref.as_bytes()) && identity != expected {
            let exists = entry.path.try_exists()?;
            let status = if !exists {
                "missing directory (stale registration)"
            } else if entry.prunable {
                "existing directory with a stale registration"
            } else if index == 0 {
                "primary checkout"
            } else {
                "existing checkout"
            };
            let hint = if index == 0 {
                "the issue branch is checked out in the primary checkout; resolve it manually without moving or replacing the primary checkout"
            } else if !exists || entry.prunable {
                "inspect the stale registration and recover or repair it manually before retrying; trk will not prune, recreate, or move it"
            } else {
                "after confirming the registered checkout is not in use, an operator can run `git worktree move <registered-path> <expected-path>`; trk will not move or adopt it"
            };
            return Err(conflict(
                format!(
                    "branch {branch_ref} is registered at {}: {status}",
                    entry.path.display()
                ),
                hint,
            )
            .with_detail("registered_path", json!(entry.path)));
        }
        if identity == expected {
            matching = Some(entry);
        }
    }
    if let Some(entry) = matching {
        if !path.try_exists()? || entry.prunable {
            return Err(conflict(
                format!(
                    "registered path {} has a missing directory or stale registration",
                    entry.path.display()
                ),
                "inspect and recover or repair the registration manually before retrying; trk will not prune or recreate it",
            ));
        }
        if entry.branch != Some(branch_ref.as_bytes()) {
            return Err(conflict(
                format!(
                    "target is registered on {}, not {branch_ref}",
                    entry
                        .branch
                        .map_or_else(|| "a detached HEAD".into(), String::from_utf8_lossy)
                ),
                "choose a different [run].worktrees directory or resolve the target checkout manually; trk will not switch its branch",
            ));
        }
        // A registration alone is insufficient: the directory may have been replaced.
        if !path.join(".git").is_file()
            || worktree_git_path(path, "--show-toplevel").ok().as_ref() != Some(&expected)
            || worktree_git_path(path, "--git-common-dir").ok()
                != Some(worktree_git_path(checkout, "--git-common-dir")?)
            || git(path, &["symbolic-ref", "--quiet", "HEAD"]).as_deref() != Some(&branch_ref)
        {
            return Err(conflict(
                "target is not the registered linked checkout of this repository and issue branch"
                    .into(),
                "inspect the target repository and registration manually; trk will not replace or adopt the directory",
            ));
        }
        return Ok(WorktreePlan::Reuse);
    }
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && std::fs::read_dir(path)?.next().is_none() => {}
        Ok(_) => {
            return Err(conflict(
                "target is occupied and is not a registered linked checkout of this repository"
                    .into(),
                "choose a different [run].worktrees directory or resolve the occupied target manually; trk will not replace or adopt it",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(WorktreePlan::Create)
}

/// Use the same reverse registration, Git common directory and branch checks
/// for collection as for reuse. A creatable path is never an owned checkout.
pub(crate) fn verify_linked_worktree(
    checkout: &Path,
    path: &Path,
    id: &str,
    branch: &str,
) -> Result<()> {
    match select_worktree(checkout, path, id, branch)? {
        WorktreePlan::Reuse => Ok(()),
        WorktreePlan::Create => Err(Error::new(
            Code::InvalidState,
            "not a registered linked worktree",
        )),
    }
}

fn ensure_worktree(
    checkout: &Path,
    path: &Path,
    branch: &str,
    base: &str,
    plan: WorktreePlan,
) -> Result<()> {
    if matches!(plan, WorktreePlan::Reuse) {
        return Ok(());
    }
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    let exists = git(
        checkout,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_some();
    let mut command = crate::env::git_command(checkout);
    command.args(["worktree", "add"]).arg(path);
    if exists {
        command.arg(branch);
    } else {
        command.args(["-b", branch, base]);
    }
    let out = command.output()?;
    if !out.status.success() {
        return Err(Error::new(
            Code::Internal,
            format!(
                "git worktree add failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(())
}

fn trk_bin() -> String {
    std::env::current_exe()
        .ok()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .map_or_else(|| "trk".into(), |p| p.to_string_lossy().to_string())
}

/// Keep terminal ownership unchanged, but allow trk to clean up after interruption.
fn foreground_status(shell_command: &str) -> std::io::Result<ExitStatus> {
    let mut signals = crate::session::Signals::register()?;
    let mut child = Command::new("sh").arg("-c").arg(shell_command).spawn()?;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if signals.escalate(&child, Duration::from_secs(2)).is_some() {
            child.kill()?;
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// Launch preparation acts as a newly allocated actor, not the invoking session.
fn launch_store(env: &Env, browser: bool) -> Result<trk_core::Store> {
    let mut opts = if browser {
        env.installation_opts()?
    } else {
        env.store_opts()?
    };
    opts.run_authority = None;
    trk_core::Store::open(&env.loc.home.db, opts)
}

pub(crate) fn run(env: &Env, store: &trk_core::Store, a: &RunArgs) -> Result<Out> {
    let limit = a.limit.unwrap_or(1);
    if limit == 0 {
        return Err(trk_core::error::bad_args("--limit must be positive"));
    }
    if a.id.is_some() && (a.query.is_some() || a.limit.is_some()) {
        return Err(trk_core::error::bad_args(
            "an issue ID cannot be combined with --query or --limit",
        ));
    }
    if a.foreground && limit > 1 {
        return Err(trk_core::error::bad_args(
            "--foreground cannot be combined with --limit greater than one",
        ));
    }
    let human = env.actor()?;
    if let Some(id) = a.id.as_deref() {
        let issue = store.read(Some(human), |c| {
            let id = c.resolve_id(id)?;
            c.issue_view(
                &c.issue(&id)?,
                With {
                    deps: true,
                    ..Default::default()
                },
            )
        })?;
        return run_one(env, store, a, &issue, None, None);
    }
    let query = crate::query::resolve(
        env,
        a.query.as_deref().unwrap_or(""),
        None,
        None,
        None,
        true,
    )?;
    let issues = store.read(Some(human), |c| {
        c.list(
            &query.query,
            query.sort.as_deref(),
            Some(query.limit.unwrap_or(limit).min(limit)),
        )
    })?;
    let Some(first) = issues.first() else {
        return Err(
            Error::new(Code::NotFound, "no ready issues match the query")
                .with_hint("use `trk ready QUERY` to inspect matching ready work"),
        );
    };
    if limit == 1 {
        return run_one(env, store, a, first, None, Some(&query.query));
    }

    // Fix the ordered selection once. Each attempt claims independently; a lost
    // claim or failed launch neither reserves later issues nor selects a replacement.
    let status = if a.dry_run {
        "preview"
    } else if a.print {
        "prepared"
    } else {
        "started"
    };
    let mut results = Vec::with_capacity(issues.len());
    let mut first_error = None;
    for issue in issues {
        let id = &issue.id;
        match run_one(env, store, a, &issue, None, Some(&query.query)) {
            Ok(Out::Data(data) | Out::Text(_, data)) => {
                results.push(json!({"issue": id, "status": status, "data": data}));
            }
            Ok(_) => unreachable!("run returns a launch spec or session outcome"),
            Err(error) => {
                first_error.get_or_insert(error.code());
                results.push(json!({"issue": id, "status": "failed", "error": error.to_json()}));
            }
        }
    }
    if let Some(code) = first_error {
        return Err(Error::new(
            code,
            "some batch attempts failed; successful launches are retained",
        )
        .with_detail("limit", limit)
        .with_detail("dry_run", a.dry_run)
        .with_detail("results", results));
    }
    Ok(Out::Data(
        json!({"limit": limit, "dry_run": a.dry_run, "results": results}),
    ))
}

pub(crate) fn run_one(
    env: &Env,
    store: &trk_core::Store,
    a: &RunArgs,
    issue: &IssueView,
    worker: Option<crate::worker::Launch<'_>>,
    selection_query: Option<&str>,
) -> Result<Out> {
    require_ready(issue)?;
    schema2::run(env, store, a, &issue.id, worker, selection_query, None)
}

fn require_ready(issue: &IssueView) -> Result<()> {
    let IssueView {
        id,
        state,
        claim,
        derived,
        ..
    } = issue;

    // Revalidate the selected issue before compiling its launch plan.
    if !derived.ready {
        if let Some(c) = claim {
            return Err(Error::new(
                Code::ClaimedByOther,
                format!("{id} is claimed by {}", c.actor),
            )
            .with_issue(id)
            .with_hint(format!(
                "see `trk sessions`; `trk attach {id}` to take over"
            )));
        }
        let b = &derived.blocked_by;
        if !b.is_empty() {
            return Err(Error::new(Code::Blocked, format!("{id} is blocked"))
                .with_issue(id)
                .with_detail("blocked_by", json!(b)));
        }
        let mut e =
            Error::new(Code::InvalidState, format!("{id} is {state}, not ready")).with_issue(id);
        if *state != State::Open {
            e = e.with_hint(format!("trk reopen {id}"));
        }
        return Err(e);
    }
    Ok(())
}

/// Recorded-launcher terminal presence, not harness readiness or claim authority.
pub(crate) fn session_alive(
    launcher: &Launcher,
    host: Option<&str>,
    terminal: Option<&str>,
) -> Option<bool> {
    let host = host.filter(|host| !host.trim().is_empty())?;
    if hostname() != Some(host) {
        return None;
    }
    let terminal = terminal.filter(|name| !name.trim().is_empty())?;
    launcher.exists(terminal)
}

fn claim_session_alive(env: &Env, claim: &ClaimView) -> Result<Option<bool>> {
    if let Some(run_id) = claim.run_id.as_deref()
        && let Some(record) = env.store()?.read(None, |c| c.rex_run(run_id))?
    {
        return Ok(
            if hostname() == claim.host.as_deref() && claim.host.is_some() {
                crate::rex::alive(&record)
            } else {
                None
            },
        );
    }
    let Some(terminal) = claim
        .terminal
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    else {
        return Ok(None);
    };
    let launcher = match launcher::recorded(env, claim.run_id.as_deref(), claim.launcher.as_deref())
    {
        Ok(Some(launcher)) => launcher,
        Ok(None) => return Ok(None),
        Err(error) if error.code() == Code::ConfigInvalid => return Ok(None),
        Err(error) => return Err(error),
    };
    if launcher.is_rex() {
        return Ok(None);
    }
    Ok(session_alive(
        &launcher,
        claim.host.as_deref(),
        Some(terminal),
    ))
}

#[derive(serde::Serialize)]
pub(crate) struct RunStatus {
    #[serde(flatten)]
    run: RunView,
    // Compatibility field: historical harness-aware semantics for embedded hosts.
    session_alive: Option<bool>,
    terminal_presence: Option<bool>,
    harness_ready: Option<bool>,
    claim_authority: &'static str,
    recovery: Option<String>,
    diagnostics: Option<crate::run_status::RunStatus>,
}

pub(crate) fn session_rows(env: &Env, store: &trk_core::Store) -> Result<Vec<RunStatus>> {
    let now = store.now();
    store
        .read(None, |c: &trk_core::Ctx<'_>| c.runs())?
        .into_iter()
        .map(|run| {
            let diagnostics = run
                .claim
                .run_id
                .as_deref()
                .map(|id| {
                    store.read(None, |c| {
                        crate::run_status::inspect(env, c, c.run_record(id)?)
                    })
                })
                .transpose()?;
            let (terminal_presence, harness_ready, recovery, session_alive) =
                if let Some(status) = &diagnostics {
                    let verified = status.record.omp.is_some();
                    let alive = if verified {
                        status.harness_ready
                    } else {
                        status.terminal_presence
                    };
                    (
                        status.terminal_presence,
                        status.harness_ready,
                        status.recovery.clone(),
                        alive,
                    )
                } else {
                    let presence = claim_session_alive(env, &run.claim)?;
                    (presence, None, None, presence)
                };
            Ok(RunStatus {
                session_alive,
                terminal_presence,
                harness_ready,
                claim_authority: if run.state != State::Claimed {
                    "none"
                } else if run.claim.lease_until.as_deref().is_some_and(|until| {
                    until
                        .parse::<jiff::Timestamp>()
                        .is_ok_and(|until| until <= now)
                }) {
                    "expired"
                } else {
                    "claimed"
                },
                recovery,
                diagnostics,
                run,
            })
        })
        .collect()
}

pub(crate) fn sessions(env: &Env) -> Result<Out> {
    let runs = session_rows(env, &env.store()?)?;
    let mut t = comfy_table::Table::new();
    t.load_style(comfy_table::presets::NOTHING);
    t.set_header([
        "ISSUE",
        "RUN",
        "LAUNCHER",
        "STATE",
        "WAITING",
        "WAIT REASON",
        "AGENT",
        "HARNESS",
        "TERMINAL",
        "LEASE",
        "PRESENCE",
        "READY",
        "CLAIM",
        "RECOVERY",
        "TITLE",
    ]);
    for r in &runs {
        t.add_row([
            r.run.issue.clone(),
            r.run.claim.run_id.as_deref().unwrap_or_default().to_owned(),
            r.run.claim.launcher.clone().unwrap_or_default(),
            r.run.state.to_string(),
            match r.run.waiting.as_ref().filter(|waiting| {
                waiting.accepted.as_ref().is_some_and(|wait| {
                    matches!(wait.payload, trk_core::waits::WaitPayload::Gated { .. })
                })
            }) {
                Some(w) if w.on_pass == trk_core::model::OnPass::Wake => "pass wakes".into(),
                Some(_) => "pass closes".into(),
                None => String::new(),
            },
            r.run
                .waiting
                .as_ref()
                .and_then(|w| w.reason.clone())
                .unwrap_or_default(),
            r.run.claim.agent.clone().unwrap_or_default(),
            r.run.harness.clone().unwrap_or_default(),
            r.run.claim.terminal.clone().unwrap_or_default(),
            match r.run.claim.lease_until.as_deref() {
                Some(until) if r.run.state == State::Waiting => format!("historical {until}"),
                Some(until) => until.into(),
                None => String::new(),
            },
            match r.terminal_presence {
                Some(true) => "present".into(),
                Some(false) => "absent".into(),
                None => "unknown".into(),
            },
            match r.harness_ready {
                Some(true) => "ready".into(),
                Some(false) => "not ready".into(),
                None => "unknown".into(),
            },
            r.claim_authority.into(),
            r.recovery.clone().unwrap_or_default(),
            r.run.title.clone(),
        ]);
    }
    let text = if runs.is_empty() {
        "no active or waiting agent sessions".to_string()
    } else {
        t.to_string()
    };
    Ok(Out::Text(text, json!(runs)))
}

/// Durable history does not depend on a live claim or a reachable terminal.
pub(crate) fn history(env: &Env, id: &str) -> Result<Out> {
    let runs: Vec<Value> = crate::server::read(
        env,
        trk_app::tracking::queries::Read::Runs { id: id.to_owned() },
    )?;
    let mut table = comfy_table::Table::new();
    table.load_style(comfy_table::presets::NOTHING);
    table.set_header([
        "RUN",
        "LAUNCHER",
        "PHASE",
        "CLAIM",
        "WAIT REASON",
        "PRESENCE",
        "READY",
        "DELIVERY",
        "OUTCOME",
        "RECOVERY",
    ]);
    for status in &runs {
        table.add_row([
            status["id"].as_str().unwrap_or_default(),
            status["launcher"].as_str().unwrap_or_default(),
            status["phase"].as_str().unwrap_or_default(),
            status["claim_authority"].as_str().unwrap_or_default(),
            status["waiting"]["reason"]
                .as_str()
                .or_else(|| status["waiting"]["pending_work"].as_str())
                .unwrap_or_default(),
            match status["terminal_presence"].as_bool() {
                Some(true) => "present",
                Some(false) => "absent",
                None => "unknown",
            },
            match status["harness_ready"].as_bool() {
                Some(true) => "ready",
                Some(false) => "not ready",
                None => "unknown",
            },
            status["delivery"]["inbox"]
                .as_array()
                .and_then(|messages| messages.last())
                .and_then(|message| message["state"].as_str())
                .or_else(|| status["delivery"]["wake"]["status"].as_str())
                .unwrap_or("unknown"),
            status["outcome"].as_str().unwrap_or_default(),
            status["recovery"].as_str().unwrap_or_default(),
        ]);
    }
    let text = if runs.is_empty() {
        "no managed runs".into()
    } else {
        table.to_string()
    };
    Ok(Out::Text(text, Value::Array(runs)))
}

fn terminal_of(env: &Env, id: &str) -> Result<(String, Claim, Launcher)> {
    let (id, claim) = env.store()?.read(None, |c| {
        let id = c.resolve_id(id)?;
        let claim = c
            .session_claim(&id)?
            .filter(|claim| {
                claim
                    .terminal
                    .as_deref()
                    .is_some_and(|name| !name.trim().is_empty())
            })
            .ok_or_else(|| {
                Error::new(
                    Code::NotFound,
                    format!("{id} has no running session terminal"),
                )
            })?;
        Ok((id, claim))
    })?;
    let launcher = session_launcher(env, &claim)?.ok_or_else(|| {
        Error::new(
            Code::InvalidState,
            format!("{id}: session has no named launcher profile"),
        )
        .with_issue(&id)
        .with_hint("this terminal cannot be controlled by trk; open it directly, or start a replacement session with `trk run` once the issue is open")
    })?;
    Ok((id, claim, launcher))
}

pub(crate) fn attach_run(env: &Env, id: &str, run_id: Option<&str>) -> Result<Out> {
    let (id, run_id, terminal, l) = if let Some(run_id) = run_id {
        let (id, record) = env.store()?.read(None, |c| {
            let id = c.resolve_id(id)?;
            let record = c.run_record(run_id)?;
            if record.issue_id.as_str() != id {
                return Err(Error::new(
                    Code::BadArgs,
                    "run does not belong to the requested issue",
                ));
            }
            if record.worker.is_some() && c.worker_route_unconfirmed(run_id)? {
                return Err(unavailable_session(&id));
            }
            Ok((id, record))
        })?;
        let launcher = env
            .store()?
            .read(None, |c| launcher::for_run(env, c, &record))?
            .ok_or_else(|| {
                Error::new(Code::InvalidState, "run has no recorded launcher profile")
            })?;
        let terminal = record
            .terminal
            .filter(|name| !name.trim().is_empty())
            .ok_or_else(|| Error::new(Code::NotFound, "run has no recorded terminal"))?;
        (id, Some(record.id), terminal, launcher)
    } else {
        let (id, claim, launcher) = terminal_of(env, id)?;
        (
            id,
            claim.run_id,
            claim
                .terminal
                .ok_or_else(|| Error::new(Code::NotFound, "claim has no terminal"))?,
            launcher,
        )
    };
    let name = terminal.as_str();
    if l.is_rex() {
        let rex = env
            .store()?
            .read(None, |c| {
                run_id
                    .as_deref()
                    .map(|id| c.rex_run(id))
                    .transpose()
                    .map(Option::flatten)
            })?
            .ok_or_else(|| {
                Error::new(Code::InvalidState, "Rex terminal has no pinned run binding")
            })?;
        crate::rex::focus(&rex)?;
        return Ok(Out::Text(
            format!("showing Rex session for {id}"),
            json!({"issue": id, "run_id": run_id, "launcher": l.name, "terminal": name, "inspection_only": true}),
        ));
    }
    if !l.focus(name)?
        && let Some((false, _)) = l.operation(l.profile.attach.as_deref(), name, None, true)?
    {
        return Err(Error::new(Code::Internal, format!("attach to {name} failed")).with_issue(&id));
    }
    Ok(Out::Silent(
        json!({"issue": id, "run_id": run_id, "launcher": l.name, "terminal": name, "inspection_only": true}),
    ))
}

pub(crate) fn send(env: &Env, id: &str, text: &str) -> Result<Out> {
    let (id, claim, l) = terminal_of(env, id)?;
    send_to(env, &id, claim, &l, text)
}

pub(crate) fn send_to(env: &Env, id: &str, claim: Claim, l: &Launcher, text: &str) -> Result<Out> {
    let mut store = env.store()?;
    let actor = env.actor()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let execution = store.write(actor, false, |c| {
        if claim
            .run_id
            .as_deref()
            .map(|run| c.worker_route_unconfirmed(run))
            .transpose()?
            .unwrap_or(false)
            || c.session_claim(id)?.is_none_or(|current| {
                current.id != claim.id
                    || current.run_id != claim.run_id
                    || current.authority_generation != claim.authority_generation
                    || current.terminal != claim.terminal
                    || current.launcher != claim.launcher
            })
        {
            return Err(
                Error::new(Code::InvalidState, "session changed before delivery").with_issue(id),
            );
        }
        let execution = c.reserve_execution(id, trk_core::execution::Kind::Send, None)?;
        execution.phase(c, "delivering", Some(claim.id))?;
        Ok(execution)
    })?;
    let result = send_reserved(env, &execution, id, claim, l, text);
    store.write(actor, false, |c| {
        execution.phase(c, "finished", None)?;
        execution.release(c)
    })?;
    result
}

fn send_reserved(
    env: &Env,
    execution: &Execution,
    id: &str,
    claim: Claim,
    l: &Launcher,
    text: &str,
) -> Result<Out> {
    if let Some(record) = direct_rex(env, claim.run_id.as_deref())? {
        env.store()?.read(None, |c| execution.delivery(c, None))?;
        crate::rex::send(&record, &delivery("trk-send", env.actor()?, text))?;
        return Ok(Out::Text(
            format!("sent to {}", claim.terminal.as_deref().unwrap_or_default()),
            json!({"issue":id,"run_id":record.run_id,"terminal":record.block_id,"delivered":true}),
        ));
    }
    if l.is_rex() {
        return Err(unsupported_rex_harness());
    }
    let name = claim
        .terminal
        .ok_or_else(|| Error::new(Code::NotFound, "claim has no terminal"))?;
    let Some(tmpl) = l.profile.send.as_deref().filter(|tmpl| !tmpl.is_empty()) else {
        return Ok(Out::Silent(
            json!({"issue": id, "terminal": name, "supported": false}),
        ));
    };
    let mut vars = BTreeMap::new();
    vars.insert("name", name.clone());
    vars.insert("text", delivery("trk-send", env.actor()?, text));
    let (ok, out) = send_with_retry(
        tmpl,
        &vars,
        l.send_retries,
        l.send_retry_delay,
        l.cwd.as_deref(),
        Some((env, execution)),
    )?;
    if !ok {
        return Err(
            Error::new(Code::Internal, format!("send to {name} failed: {out}")).with_issue(id),
        );
    }
    Ok(Out::Text(
        format!("sent to {name}"),
        json!({"issue": id, "terminal": name, "output": out}),
    ))
}

pub(crate) fn resume(
    env: &Env,
    id: &str,
    message: &str,
    allow_pass_wake: bool,
    start_if_gone: bool,
    expect_wait_id: Option<&str>,
) -> Result<Value> {
    crate::check::with_queue_lock(env, || {
        resume_locked(
            env,
            id,
            message,
            allow_pass_wake,
            start_if_gone,
            expect_wait_id,
            None,
        )
    })
}

struct ResumeOrigin {
    id: String,
    revision: i64,
    wait_id: Option<String>,
    previous: Claim,
}

fn unavailable_session(id: &str) -> Error {
    Error::new(Code::InvalidState, format!("{id}: original waiting session is absent, not live locally, or cannot receive instructions"))
        .with_issue(id)
        .with_hint(format!("restore local session/terminal/send access and retry resume; only if you independently confirm it is gone, use `trk reopen {id} -m \"start a replacement\"` then `trk run {id}`"))
}

fn resume_origin(
    c: &trk_core::Ctx<'_>,
    id: &str,
    expect_wait_id: Option<&str>,
    queued: Option<i64>,
) -> Result<ResumeOrigin> {
    let id = c.resolve_id(id)?;
    let issue = c.issue(&id)?;
    if issue.state != State::Waiting || c.active_claim(&id)?.is_some() {
        return Err(Error::new(
            Code::InvalidState,
            format!(
                "{id} is {}; only an unclaimed waiting issue can resume",
                issue.state
            ),
        )
        .with_issue(&id));
    }
    if c.resumption(&id)?.map(|pending| pending.seq) != queued {
        return Err(
            Error::new(Code::Busy, "waiting continuation changed or already queued")
                .with_issue(&id),
        );
    }
    let wait_id = c.accepted_wait(&id)?.map(|wait| wait.wait_id);
    if expect_wait_id.is_some() && expect_wait_id != wait_id.as_deref() {
        return Err(Error::new(
            Code::InvalidState,
            "waiting session changed; resume refused",
        )
        .with_issue(&id));
    }
    let previous = c
        .session_claim(&id)?
        .ok_or_else(|| unavailable_session(&id))?;
    if !ActorId::parse(&previous.actor)?.is_agent()
        || previous
            .terminal
            .as_deref()
            .is_none_or(|name| name.trim().is_empty())
    {
        return Err(unavailable_session(&id));
    }
    if let Some(run) = previous.run_id.as_deref()
        && c.host_managed(run)?
    {
        return Err(unsupported_rex_harness().with_issue(&id));
    }
    Ok(ResumeOrigin {
        revision: c.issue_revision(&id)?,
        id,
        wait_id,
        previous,
    })
}

pub(crate) fn resume_locked(
    env: &Env,
    id: &str,
    message: &str,
    allow_pass_wake: bool,
    start_if_gone: bool,
    expect_wait_id: Option<&str>,
    queued: Option<i64>,
) -> Result<Value> {
    let actor = env.actor()?.to_string();
    if ActorId::parse(&actor)?.is_agent() {
        return Err(Error::new(Code::NotPermitted, "only a human may authorize trk resume")
            .with_issue(id)
            .with_hint(format!("ask the human to run `trk resume {id} --message \"resume instructions\"`; when enabled, the original waiting agent may report a direct human reply in that chat with `trk resume {id} --chat-reply --message \"reply\"`")));
    }
    let message = message.trim();
    if message.is_empty() {
        return Err(trk_core::error::bad_args("resume needs a nonempty message"));
    }
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let ResumeOrigin {
        id,
        revision,
        wait_id,
        previous,
    } = store.read(None, |c| resume_origin(c, id, expect_wait_id, queued))?;
    let unavailable = || unavailable_session(&id);
    let defer = |c: &mut trk_core::Ctx<'_>| -> Result<bool> {
        if queued.is_some() {
            return Ok(c
                .next_resumption()?
                .is_none_or(|next| Some(next.seq) != queued));
        }
        let Some(wait_id) = wait_id.as_deref() else {
            return Ok(false);
        };
        c.defer_human_resume(&previous, wait_id, message, allow_pass_wake, start_if_gone)
    };
    let queued_receipt = || json!({"issue":id,"outcome":"queued","delivered":false});
    if store.read(None, |c| c.worker_route_pending(&previous))? {
        if store.write(&actor, false, defer)? {
            return Ok(queued_receipt());
        }
        return Err(unavailable());
    }
    let launcher = match session_launcher(env, &previous) {
        Ok(launcher) => launcher.ok_or_else(unavailable)?,
        Err(error) => {
            if store.write(&actor, false, |c| {
                Ok(c.worker_policy_unavailable(&previous)? && defer(c)?)
            })? {
                return Ok(queued_receipt());
            }
            return Err(error);
        }
    };
    let session = match session_terminal(&previous)
        .and_then(|name| routed_session(env, &previous, launcher, name))
    {
        Ok(session) => session,
        Err(problem) if start_if_gone && problem.status == WakeStatus::GoneTerminal => {
            let wait_id = wait_id.as_deref().ok_or_else(unavailable)?;
            let args = RunArgs {
                note: Some(message.to_owned()),
                ..Default::default()
            };
            let Some(execution) = store.write(&actor, false, |c| {
                if defer(c)? {
                    return Ok(None);
                }
                c.reserve_execution(&id, trk_core::execution::Kind::Resume, None)
                    .map(Some)
            })?
            else {
                return Ok(queued_receipt());
            };
            let launch = schema2::run(
                env,
                &store,
                &args,
                &id,
                None,
                None,
                Some(Replacement::Human {
                    execution: &execution,
                    previous: &previous,
                    wait_id,
                    revision,
                }),
            );
            store.write(&actor, false, |c| {
                execution.phase(c, "finished", None)?;
                execution.release(c)
            })?;
            if matches!(&launch, Err(Error::Coded(e)) if e.detail.get("worker_full") == Some(&Value::Bool(true)))
            {
                if queued.is_none() {
                    store.write(&actor, false, |c| {
                        c.queue_human_replacement(&previous, wait_id, message, allow_pass_wake)
                    })?;
                }
                return Ok(queued_receipt());
            }
            let launch = launch.map_err(|error| {
                    if error.hint().is_some() {
                        return error;
                    }
                    let error = match error {
                        Error::Coded(_) => error,
                        _ => Error::new(error.code(), error.to_string()),
                    };
                    error.with_issue(&id).with_hint(format!(
                        "inspect `trk show {id} --with notes,runs,claims`; retry resume only if still waiting, or use `trk run {id}` if open"
                    ))
                })?;
            let Out::Text(_, mut data) = launch else {
                unreachable!("a replacement requests a normal tracked start");
            };
            data["outcome"] = json!("replacement_started");
            data["allow_pass_wake"] = json!(false);
            data["replaced_claim"] = json!(previous.id);
            data["replaced_run"] = json!(previous.run_id);
            return Ok(data);
        }
        Err(problem) if problem.status == WakeStatus::GoneTerminal => {
            return Err(unavailable().with_hint(format!(
                    "retry with `trk resume {id} --start-if-gone --message \"instructions\"` to authorize a replacement, or use `trk reopen {id} -m \"start a replacement\"` then `trk run {id}`"
                )));
        }
        Err(problem) => return Err(unavailable().with_detail("liveness", json!(problem))),
    };
    let pass_policy = if allow_pass_wake {
        "The human explicitly authorized one further successful pass wake for this session."
    } else {
        "This resume does not replenish the successful-pass wake allowance."
    };
    let instructions = format!(
        "Human-authorized resume for {id}. Your original session's claim has been restored with a fresh lease. \
             Continue using the issue's notes and these human instructions. End this turn with close, wait, or release as appropriate. \
             This manual resume does not consume or reset the automatic failed-gate wake budget. \
             {pass_policy}\n\n{message}"
    );
    let Some((claim, execution)) = store.write(&actor, false, |c| {
        if defer(c)? {
            return Ok(None);
        }
        let execution = c.reserve_execution(&id, trk_core::execution::Kind::Resume, None)?;
        let claim = c.resume(&id, previous.id, revision, message, allow_pass_wake)?;
        execution.phase(c, "delivering", Some(claim.id))?;
        Ok(Some((claim, execution)))
    })?
    else {
        return Ok(queued_receipt());
    };
    if let Err(error) = session.send(env, &execution, "human-resume", &instructions) {
        let reopened = store.write(&actor, false, |c| {
            execution.phase(c, "finished", None)?;
            let reopened = c.resume_failed(&id, claim.id, &error.to_string())?;
            execution.release(c)?;
            Ok(reopened)
        })?;
        return Err(
            Error::new(Code::Internal, format!("resume delivery failed: {error}"))
                .with_issue(&id)
                .with_detail("claim", claim.id)
                .with_detail("reopened", reopened)
                .with_hint(if reopened {
                    format!("the restored claim ended; a human may run `trk run {id}`")
                } else {
                    format!(
                        "the restored claim changed; inspect `trk show {id}` before further action"
                    )
                }),
        );
    }
    store.write(&actor, false, |c| {
        execution.phase(c, "finished", None)?;
        c.resume_delivered(&id, claim.id)?;
        execution.release(c)
    })?;
    Ok(
        json!({"issue": id, "actor": claim.actor, "terminal": claim.terminal, "outcome": "resumed",
                   "claim": claim.id, "resumed_from": previous.id, "message": message,
                   "delivered": true, "allow_pass_wake": allow_pass_wake}),
    )
}

pub(crate) fn replace_gate_session(
    env: &Env,
    store: &trk_core::Store,
    request: &trk_core::ops::GateReplacement<'_>,
    message: &str,
    delivered: Option<crate::check::Delivery<'_>>,
) -> Result<Value> {
    let previous = request.previous;
    let id = previous.issue_id.as_str();
    let run_id = previous
        .run_id
        .as_deref()
        .ok_or_else(|| Error::new(Code::InvalidState, "original claim has no tracked run"))?;
    let run = store.read(None, |c| c.run_record(run_id))?;
    if run.branch.is_some() != previous.worktree.is_some() {
        return Err(Error::new(
            Code::InvalidState,
            "the original issue branch binding cannot be preserved",
        ));
    }
    let args = RunArgs {
        note: Some(delivery(
            "queue-gate-replacement",
            trk_core::wake::QUEUE_WAKE_ACTOR,
            message,
        )),
        ..Default::default()
    };
    let Out::Text(_, data) = schema2::run(
        env,
        store,
        &args,
        id,
        None,
        None,
        Some(Replacement::Queue(*request, delivered)),
    )?
    else {
        unreachable!("queue replacement requests a tracked start");
    };
    Ok(data)
}

/// A live original waiting session, selected before restoring its claim.
pub(crate) struct WaitingSession {
    pub claim: i64,
    terminal: String,
    launcher: Launcher,
    rex: Option<trk_core::rex::RexRun>,
}

impl WaitingSession {
    fn send(&self, env: &Env, execution: &Execution, source: &str, text: &str) -> Result<()> {
        let actor = env.actor()?;
        if let Some(record) = &self.rex {
            env.store()?.read(None, |c| execution.delivery(c, None))?;
            return crate::rex::send(record, &delivery(source, actor, text));
        }
        let mut vars = BTreeMap::new();
        vars.insert("name", self.terminal.clone());
        vars.insert("text", delivery(source, actor, text));
        let (ok, out) =
            send_with_retry(
                self.launcher.profile.send.as_deref().ok_or_else(|| {
                    Error::new(Code::ConfigInvalid, "launcher has no send operation")
                })?,
                &vars,
                self.launcher.send_retries,
                self.launcher.send_retry_delay,
                self.launcher.cwd.as_deref(),
                Some((env, execution)),
            )?;
        if !ok {
            return Err(Error::new(
                Code::Internal,
                format!("send to {} failed: {out}", self.terminal),
            ));
        }
        Ok(())
    }

    /// The terminal may disappear between route selection and claim restoration.
    pub(crate) fn deliver(
        &self,
        env: &Env,
        execution: &Execution,
        source: &str,
        text: &str,
    ) -> std::result::Result<(), WakeDisposition> {
        let issue = &execution.issue_id;
        if let Some(record) = &self.rex {
            if crate::rex::alive(record) != Some(true) {
                return Err(wake_problem(
                    issue,
                    WakeStatus::LivenessUnknown,
                    "The pinned Rex block is gone or unavailable.",
                ));
            }
        } else {
            terminal_ready(&self.launcher, &self.terminal, issue)?;
        }
        self.send(env, execution, source, text)
            .map_err(|error| wake_problem(issue, WakeStatus::DeliveryFailed, error.to_string()))
    }
}

fn wake_problem(issue: &str, status: WakeStatus, detail: impl Into<String>) -> WakeDisposition {
    WakeDisposition {
        status,
        detail: detail.into(),
        next_action: Some(format!(
            "Inspect `trk show {issue} --with notes`; a human may start a tracked replacement with `trk run {issue}` while it is open. No replacement was launched."
        )),
    }
}

fn terminal_ready(
    launcher: &Launcher,
    terminal: &str,
    issue: &str,
) -> std::result::Result<(), WakeDisposition> {
    match launcher.exists(terminal) {
        Some(true) => Ok(()),
        Some(false) => Err(wake_problem(
            issue,
            WakeStatus::GoneTerminal,
            format!("The original terminal {terminal} is gone."),
        )),
        None => Err(wake_problem(
            issue,
            WakeStatus::LivenessUnknown,
            format!(
                "Could not establish liveness of the original terminal {terminal}; restore launcher access before retrying."
            ),
        )),
    }
}

fn session_terminal(claim: &Claim) -> std::result::Result<&str, WakeDisposition> {
    let issue = claim.issue_id.as_str();
    let name = claim
        .terminal
        .as_deref()
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| {
            wake_problem(
                issue,
                WakeStatus::MissingTerminal,
                "The latest waiting claim has no terminal; older sessions are not eligible.",
            )
        })?;
    let host = claim
        .host
        .as_deref()
        .filter(|host| !host.trim().is_empty())
        .ok_or_else(|| {
            wake_problem(
                issue,
                WakeStatus::UnknownHost,
                "The original session's host is unknown.",
            )
        })?;
    let local = hostname().ok_or_else(|| {
        wake_problem(
            issue,
            WakeStatus::UnknownHost,
            "The local host could not be identified.",
        )
    })?;
    if host != local {
        return Err(wake_problem(
            issue,
            WakeStatus::NonlocalHost,
            format!(
                "The original session is on nonlocal host {host}; run the waiting queue on that host to deliver there."
            ),
        ));
    }
    Ok(name)
}

/// Select from the durable run, not today's launcher or harness configuration.
fn direct_rex(env: &Env, run: Option<&str>) -> Result<Option<trk_core::rex::RexRun>> {
    let Some(run) = run else { return Ok(None) };
    env.store()?.read(None, |c| {
        let record = c.run_record(run)?;
        Ok(
            if matches!(
                record.harness.as_deref(),
                Some("omp" | "claude" | "claude-code" | "codex" | "pi")
            ) && record.omp.is_none()
                && !c.host_managed(run)?
            {
                record.rex
            } else {
                None
            },
        )
    })
}

fn session_launcher(env: &Env, claim: &Claim) -> Result<Option<Launcher>> {
    launcher::recorded(env, claim.run_id.as_deref(), claim.launcher.as_deref())
}

fn routed_session(
    env: &Env,
    claim: &Claim,
    launcher: Launcher,
    name: &str,
) -> std::result::Result<WaitingSession, WakeDisposition> {
    let issue = claim.issue_id.as_str();
    if launcher.is_rex()
        && let Some(record) = direct_rex(env, claim.run_id.as_deref())
            .map_err(|error| wake_problem(issue, WakeStatus::SendUnavailable, error.to_string()))?
    {
        match crate::rex::alive(&record) {
            Some(true) => {}
            Some(false) if record.registered => {
                return Err(wake_problem(
                    issue,
                    WakeStatus::GoneTerminal,
                    "The owned Rex block is gone.",
                ));
            }
            _ => {
                return Err(wake_problem(
                    issue,
                    WakeStatus::LivenessUnknown,
                    "Cannot attest the pinned Rex block.",
                ));
            }
        }
        return Ok(WaitingSession {
            claim: claim.id,
            terminal: name.to_owned(),
            launcher,
            rex: Some(record),
        });
    }
    if launcher.is_rex() {
        return Err(wake_problem(
            issue,
            WakeStatus::SendUnavailable,
            unsupported_rex_harness().to_string(),
        ));
    }
    if launcher.profile.send.as_ref().is_none_or(Vec::is_empty) {
        return Err(wake_problem(
            issue,
            WakeStatus::SendUnavailable,
            "The pinned launcher has no send operation.",
        ));
    }
    terminal_ready(&launcher, name, issue)?;
    Ok(WaitingSession {
        claim: claim.id,
        terminal: name.to_owned(),
        launcher,
        rex: None,
    })
}

pub(super) fn waiting_session(
    env: &Env,
    issue: &str,
    claim: Option<&Claim>,
    recorded: Option<&Claim>,
) -> std::result::Result<WaitingSession, WakeDisposition> {
    let (Some(claim), Some(recorded)) = (claim, recorded) else {
        return Err(wake_problem(
            issue,
            WakeStatus::MissingTerminal,
            "There is no latest claim that ended for this wait; older sessions are not eligible.",
        ));
    };
    // Diagnose claim metadata before launcher resolution, without falling back
    // to an older claim or the currently configured default launcher.
    let name = session_terminal(recorded)?;
    if !recorded.matches_waiting_session(claim) {
        return Err(wake_problem(
            issue,
            WakeStatus::Stale,
            "The recorded session no longer matches the accepted wait.",
        ));
    }
    let launcher = match session_launcher(env, claim) {
        Ok(Some(launcher)) => launcher,
        Ok(None) => {
            return Err(wake_problem(
                issue,
                WakeStatus::LauncherUnavailable,
                "The latest waiting claim has no pinned launcher profile.",
            ));
        }
        Err(error) => {
            return Err(wake_problem(
                issue,
                WakeStatus::LauncherUnavailable,
                error.to_string(),
            ));
        }
    };
    routed_session(env, claim, launcher, name)
}

/// Best-effort Herdr marker after a direct CLI close.
pub(crate) fn mark_closed_issue(env: &Env, issue: &str) -> Result<()> {
    let (claim, title) = env.store()?.read(None, |c| {
        let id = c.resolve_id(issue)?;
        Ok((c.latest_claim(&id)?, c.issue(&id)?.title))
    })?;
    let Some(claim) = claim else {
        return Ok(());
    };
    if claim.host.as_deref() != hostname() || claim.host.is_none() {
        return Ok(());
    }
    let Some(name) = claim.terminal.as_deref() else {
        return Ok(());
    };
    if let Some(launcher) = session_launcher(env, &claim)?
        && launcher.is_herdr()
    {
        launcher.rename(env, &claim, name, &format!("[closed] {title}"))?;
    }
    Ok(())
}

/// Best-effort UI update and notification to the session that left an issue waiting.
///
/// A concurrent reopen must not redirect the notification to another session.
pub(crate) fn notify_waiting_session(
    env: &Env,
    execution: &Execution,
    claim: &Claim,
    text: &str,
) -> Result<()> {
    let issue = claim.issue_id.as_str();
    let title = env.store()?.read(None, |c| {
        let current = c.issue(issue)?;
        Ok((current.is_closed()
            && c.latest_claim(issue)?
                .is_some_and(|c| c.matches_waiting_session(claim)))
        .then_some(current.title))
    })?;
    let Some(title) = title else {
        return Ok(());
    };
    let Ok(name) = session_terminal(claim) else {
        return Ok(());
    };
    let Some(launcher) = session_launcher(env, claim)? else {
        return Ok(());
    };
    // Renaming is independent of agent liveness and message delivery.
    let _ = launcher.rename(env, claim, name, &format!("[closed] {title}"));
    // Historical unsupported Rex runs never receive terminal input.
    if (!launcher.is_rex() || direct_rex(env, claim.run_id.as_deref())?.is_some())
        && let Ok(session) = routed_session(env, claim, launcher, name)
    {
        session.send(env, execution, "gate-notification", text)?;
    }
    Ok(())
}

/// Release claims whose terminal is known to be gone, recording it as a note.
pub(crate) fn reap(env: &Env) -> Result<Out> {
    let actor = env.actor()?.to_string();
    let mut store = env.store()?;
    let runs = store.read(None, |c: &trk_core::Ctx<'_>| c.runs())?;
    let mut reaped = vec![];
    for r in runs {
        if r.state != State::Claimed || claim_session_alive(env, &r.claim)? != Some(false) {
            continue;
        }
        let id = r.issue;
        let why = format!(
            "Session of {} ended: its terminal {} is gone. Claim reaped by trk reap.",
            r.claim.actor,
            r.claim.terminal.as_deref().unwrap_or(""),
        );
        if store.write(&actor, false, |c| {
            let Some(current) = c.active_claim(&id)? else {
                return Ok(false);
            };
            if current.actor != r.claim.actor
                || current.claimed_at != r.claim.claimed_at
                || current.run_id != r.claim.run_id
                || current.authority_generation != r.claim.authority_generation
                || current.host != r.claim.host
                || current.terminal != r.claim.terminal
            {
                return Ok(false);
            }
            c.reap(&id, &why)
        })? {
            reaped.push((id, r.claim.actor, why));
        }
    }
    let text = if reaped.is_empty() {
        "nothing to reap".to_string()
    } else {
        reaped
            .iter()
            .map(|(issue, actor, _)| format!("reaped {issue} ({actor})"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let data = reaped
        .into_iter()
        .map(|(issue, actor, note)| json!({"issue": issue, "actor": actor, "note": note}))
        .collect();
    Ok(Out::Text(text, Value::Array(data)))
}
