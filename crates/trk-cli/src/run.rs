//! `trk run` and friends: launcher profiles and persistent sessions.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_agent::harness::{self, LaunchInput};
use trk_core::error::{Code, Error, Result};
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
        let current = c.run_record(&run.id)?;
        if not_launched
            && current.ended_at.is_none()
            && current.authority_generation == run.authority_generation
            && c.active_claim(&run.issue_id)?.is_some_and(|claim| {
                claim.actor == run.actor
                    && claim.run_id.as_deref() == Some(run.id.as_str())
                    && claim.authority_generation == Some(run.authority_generation)
            })
        {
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
        .with_issue(&run.issue_id)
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

/// Rex owns the terminal; direct OMP keeps the compiled CLI contract while
/// pi-host alone replaces it with its qualified durable inbox transport.
fn rex_start(
    env: &Env,
    store: &mut trk_core::Store,
    run: &trk_core::run::RunRecord,
    launcher: &Launcher,
    cwd: &Path,
    input: RexInput<'_>,
) -> Result<String> {
    let hosted = run.harness.as_deref() == Some("pi-host");
    let argv = (|| -> Result<_> {
        if !hosted {
            return Ok(input.argv.to_vec());
        }
        store.opts.host_qualification = Some(crate::inbox::qualification());
        let mut argv = crate::inbox::launch_argv(input.session_dir, Path::new(&trk_bin()))?;
        argv.extend_from_slice(&input.argv[1..]);
        let text = format!("{}\n\n{}", input.instructions, input.briefing);
        store.write(input.source_actor, false, |c| {
            c.inbox_stage(&run.id, "briefing", input.source_actor, &text)
        })?;
        Ok(argv)
    })()
    .inspect_err(|error| {
        let _ = store.write(&run.actor, false, |c| {
            c.run_launch_failed(&run.id, &error.to_string())?;
            if c.active_claim(&run.issue_id)?.is_some_and(|claim| {
                claim.run_id.as_deref() == Some(run.id.as_str())
                    && claim.authority_generation == Some(run.authority_generation)
            }) {
                c.release_claim(&run.issue_id, false, Some(&error.to_string()))?;
            }
            Ok(())
        });
    })?;
    let mut environment = std::borrow::Cow::Borrowed(input.environment);
    for &key in if hosted {
        &[
            "TRK_PI_HOST_NODE",
            "TRK_PI_HOST_MODULES",
            "TRK_PI_HOST_PROVIDER",
            "TRK_PI_HOST_MODEL",
            "TRK_PI_HOST_AUTH",
            "TRK_PI_HOST_BASE_URL",
        ][..]
    } else {
        &[]
    } {
        if let Ok(value) = std::env::var(key) {
            environment.to_mut().insert(key.to_owned(), value);
        }
    }
    let mut bootstrap = vec![
        "env".into(),
        "-u".into(),
        "TRK_RUN_ID".into(),
        "-u".into(),
        "TRK_AUTHORITY_GENERATION".into(),
        format!("TRK_RUN_ID={}", run.id),
        trk_bin(),
        "session".into(),
        "supervise".into(),
        "--issue".into(),
        run.issue_id.clone(),
        "--actor".into(),
        run.actor.clone(),
        "--".into(),
    ];
    bootstrap.extend(argv);
    match crate::rex::start(
        env,
        store,
        run,
        launcher.server.as_deref().unwrap_or_default(),
        cwd,
        &bootstrap,
        &environment,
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
                if !failure.uncertain
                    && c.active_claim(&run.issue_id)?.is_some_and(|claim| {
                        claim.run_id.as_deref() == Some(run.id.as_str())
                            && claim.authority_generation == Some(run.authority_generation)
                    })
                {
                    c.release_claim(&run.issue_id, false, Some(&message))?;
                    return Ok(true);
                }
                Ok(false)
            })?;
            Err(failure.error.with_issue(&run.issue_id)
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

struct RexInput<'a> {
    argv: &'a [String],
    environment: &'a BTreeMap<String, String>,
    session_dir: &'a Path,
    instructions: &'a str,
    briefing: &'a str,
    source_actor: &'a str,
}

fn unsupported_rex_harness() -> Error {
    Error::new(Code::NotPermitted, "this harness has no qualified Rex managed ingress and execution boundary")
        .with_hint("Rex supports direct omp with legacy terminal delivery, or the explicitly selected pi-host adapter with its pinned embedded SDK runtime. Other harnesses are unsupported on Rex; existing tmux/hc/Herdr launches are unchanged.")
}

fn qualify_launch(
    harness: &str,
    launcher: Option<&Launcher>,
    model: Option<&str>,
    thinking: Option<&str>,
) -> Result<()> {
    let rex = launcher.is_some_and(Launcher::is_rex);
    if (harness == "pi-host" && !rex) || (rex && !matches!(harness, "omp" | "pi-host")) {
        return Err(unsupported_rex_harness());
    }
    if rex && harness == "pi-host" {
        crate::inbox::preflight(model, thinking)?;
    }
    Ok(())
}

/// Terminal deliveries are machine-originated even when a human invokes the CLI.
fn delivery(source: &str, actor: &str, text: &str) -> String {
    format!("[trk-delivery source={source} actor={actor:?}]\n{text}\n[/trk-delivery]")
}

/// A session that is still starting may refuse input.
fn send_with_retry(
    tmpl: &[String],
    vars: &BTreeMap<&str, String>,
    retries: Option<u64>,
    retry_delay: Option<u64>,
) -> Result<(bool, String)> {
    let mut last = (false, String::new());
    let delay = std::time::Duration::from_secs(retry_delay.unwrap_or(3));
    for attempt in 0..retries.unwrap_or(10).max(1) {
        if attempt > 0 {
            std::thread::sleep(delay);
        }
        last = run_template(tmpl, vars, false)?;
        if last.0 {
            break;
        }
    }
    Ok(last)
}

pub struct RunArgs {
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
}

#[derive(Clone, Copy)]
enum WorktreePlan {
    Create,
    Reuse,
}

fn worktree_git(checkout: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(checkout)
        .args(args)
        .output()?;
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

/// Preview and launch share this read-only decision; no checkout is adopted.
fn select_worktree(checkout: &Path, path: &Path, branch: &str) -> Result<WorktreePlan> {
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
        .with_issue(branch)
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
                        .map(String::from_utf8_lossy)
                        .unwrap_or_else(|| "a detached HEAD".into())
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
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(checkout)
        .args(["worktree", "add"])
        .arg(path);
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
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "trk".into())
}

/// Keep terminal ownership unchanged, but allow trk to clean up after interruption.
fn foreground_status(shell_command: &str) -> std::io::Result<ExitStatus> {
    struct Signals(Vec<signal_hook::SigId>);
    impl Drop for Signals {
        fn drop(&mut self) {
            for handler in self.0.drain(..) {
                signal_hook::low_level::unregister(handler);
            }
        }
    }

    let signal = Arc::new(AtomicUsize::new(0));
    let mut handlers = Signals(Vec::with_capacity(3));
    for sig in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
        handlers.0.push(signal_hook::flag::register_usize(
            sig,
            Arc::clone(&signal),
            sig as usize,
        )?);
    }
    let mut child = Command::new("sh").arg("-c").arg(shell_command).spawn()?;
    let mut interrupted = None;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        let sig = signal.load(Ordering::Relaxed);
        if sig != 0 && interrupted.is_none() {
            // The launch command execs the harness. It may already have received
            // the terminal's signal; forwarding also covers signals sent only to trk.
            unsafe { libc::kill(child.id() as libc::pid_t, sig as libc::c_int) };
            interrupted = Some(Instant::now());
        }
        if interrupted.is_some_and(|at| at.elapsed() >= Duration::from_secs(2)) {
            child.kill()?;
            return child.wait();
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

// Launch preparation acts as a newly allocated actor, not the invoking session.
fn launch_store(env: &Env) -> Result<trk_core::Store> {
    let mut opts = env.store_opts()?;
    opts.run_authority = None;
    trk_core::Store::open(&env.db, opts)
}

pub fn run(env: &Env, a: RunArgs) -> Result<Out> {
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
    let human = env.actor()?.to_string();
    let (_snapshot, store) = if a.dry_run {
        let (snapshot, store) = env.snapshot_store()?;
        (Some(snapshot), store)
    } else {
        (None, env.store()?)
    };
    let issues = if let Some(id) = a.id.as_deref() {
        vec![store.read(Some(&human), |c| {
            let id = c.resolve_id(id)?;
            c.issue_view(
                &c.issue(&id)?,
                With {
                    deps: true,
                    ..Default::default()
                },
            )
        })?]
    } else {
        let query = crate::query::resolve(
            env,
            a.query.as_deref().unwrap_or(""),
            None,
            None,
            None,
            true,
        )?;
        let issues = store.read(Some(&human), |c| {
            c.list(
                &query.query,
                query.sort.as_deref(),
                Some(query.limit.unwrap_or(limit).min(limit)),
            )
        })?;
        if issues.is_empty() {
            return Err(
                Error::new(Code::NotFound, "no ready issues match the query")
                    .with_hint("use `trk ready QUERY` to inspect matching ready work"),
            );
        }
        issues
    };
    drop(store);

    if limit == 1 {
        return run_one(
            env,
            &a,
            issues.into_iter().next().expect("selected issue"),
            None,
        );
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
        let id = issue.id.clone();
        match run_one(env, &a, issue, None) {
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
    a: &RunArgs,
    issue: IssueView,
    worker: Option<(&str, usize, bool)>,
) -> Result<Out> {
    let human = env.actor()?.to_string();
    let IssueView {
        id,
        title,
        state,
        claim,
        derived,
        issue_type,
        ..
    } = issue;

    // 1. Ready, agent and harness.
    if !derived.ready {
        if let Some(c) = &claim {
            return Err(Error::new(
                Code::ClaimedByOther,
                format!("{id} is claimed by {}", c.actor),
            )
            .with_issue(&id)
            .with_hint(format!(
                "see `trk sessions`; `trk attach {id}` to take over"
            )));
        }
        let b = &derived.blocked_by;
        if !b.is_empty() {
            return Err(Error::new(Code::Blocked, format!("{id} is blocked"))
                .with_issue(&id)
                .with_detail("blocked_by", json!(b)));
        }
        let mut e =
            Error::new(Code::InvalidState, format!("{id} is {state}, not ready")).with_issue(&id);
        if state != State::Open {
            e = e.with_hint(format!("trk reopen {id}"));
        }
        return Err(e);
    }
    if env.schema2.is_some() {
        return schema2::run(env, a, &id, &title, worker);
    }
    let (_snapshot, mut store) = if a.dry_run {
        let (snapshot, store) = env.snapshot_store()?;
        (Some(snapshot), store)
    } else {
        (None, launch_store(env)?)
    };
    let routing_config = trk_agent::routing::RoutingConfig::new(&env.config);
    let routing = routing_config.resolve(&issue_type, a.agent.as_deref())?;
    let resolved = routing_config.load(&routing)?;
    let agent = resolved.agent;
    let agent_name = agent.name.clone();
    let profiles = harness::profiles(&env.user)?;
    let hname = harness::choose(&agent, &profiles, a.harness.as_deref())?;
    let profile = profiles[&hname].clone();
    profile.builtin_args(&agent.harness.builtin_tools, &hname)?;

    // 2. Worktree.
    let checkout = env.checkout();
    let base = env.base();
    let worktree = checkout
        .as_ref()
        .filter(|_| routing.worktree)
        .map(|_| env.worktrees_dir().join(&id));
    let worktree_plan = checkout
        .as_ref()
        .zip(worktree.as_ref())
        .map(|(checkout, path)| select_worktree(checkout, path, &id))
        .transpose()?;
    let selected = if a.foreground || a.print || a.dry_run {
        None
    } else {
        Some(launcher::choose(env)?)
    };
    if !a.dry_run && !a.print {
        qualify_launch(
            &hname,
            selected.as_ref(),
            profile.resolve_model(&agent, &hname, a.model.as_deref()),
            None,
        )?;
    }

    // 3. Actor.
    let uuid = uuid::Uuid::new_v4().to_string();
    let actor = format!("agent:{hname}:{uuid}");
    let project = env.root.file_name().unwrap_or_default().to_string_lossy();
    let default_naming = Launcher::default();
    let naming = selected.as_ref().unwrap_or(&default_naming);
    let mut terminal = naming.terminal_name(&[
        ("id", &id),
        ("prefix", &env.user.issues.prefix),
        ("project", &project),
        ("agent", &agent_name),
        ("type", &routing.issue_type),
    ]);
    let session_dir = env.sessions_dir().join(&uuid);
    let cwd = if let (Some(wt), Some(project)) = (&worktree, &env.project_git) {
        let root = std::fs::canonicalize(&env.root)?;
        let relative = root.strip_prefix(&project.toplevel).map_err(|e| {
            Error::new(
                Code::Internal,
                format!("project is outside its checkout: {e}"),
            )
        })?;
        if relative.as_os_str().is_empty() {
            wt.clone()
        } else {
            wt.join(relative)
        }
    } else if routing.worktree {
        session_dir.clone()
    } else {
        env.root.clone()
    };

    let mut warnings: Vec<String> = vec![];

    // 4. Claim.
    let wt_str = worktree.as_ref().map(|w| w.to_string_lossy().to_string());
    let claim_opts = ClaimOpts {
        lease: None,
        worktree: wt_str.clone(),
        host: hostname().map(str::to_owned),
        agent: Some(agent_name.clone()),
        terminal: selected
            .as_ref()
            .filter(|l| !l.is_rex())
            .map(|_| terminal.clone()),
        launcher: selected.as_ref().and_then(|launcher| launcher.name.clone()),
        force: false,
        on_behalf_of: Some(human.clone()),
    };
    let mut attempt = None;
    let mut run = None;
    let show = |c: &trk_core::Ctx<'_>| {
        c.show(
            &id,
            With {
                deps: true,
                notes: true,
                ..Default::default()
            },
        )
    };
    let issue_now = if a.dry_run {
        let mut issue = store.read(Some(&actor), show)?;
        issue["state"] = json!("claimed");
        issue["claim"] = json!({
            "actor": actor, "agent": agent_name, "worktree": wt_str,
            "host": claim_opts.host, "terminal": claim_opts.terminal,
            "launcher": claim_opts.launcher,
        });
        issue["derived"]["ready"] = json!(false);
        issue
    } else {
        store.write(&actor, false, |c| {
            if let Some((name, slots, supervised)) = worker {
                let reservation = if supervised {
                    c.reserve_enabled_worker(name, slots, &id, claim_opts)?
                } else {
                    c.reserve_worker(name, slots, &id, claim_opts)?
                };
                attempt = Some(reservation.ok_or_else(|| {
                    Error::new(
                        Code::Busy,
                        format!("worker {name} is disabled or has no free slots"),
                    )
                    .with_detail("worker_full", true)
                })?);
            } else {
                c.claim(&id, claim_opts)?;
            }
            let claim = c.active_claim(&id)?.expect("new claim");
            run = Some(c.prepare_run(
                claim.id,
                RunOpts {
                    branch: worktree.as_ref().map(|_| id.clone()),
                    launch_intent: Some(uuid::Uuid::new_v4().to_string()),
                },
            )?);
            show(c)
        })?
    };

    let undo = |store: &mut trk_core::Store, why: &str| {
        if !a.dry_run {
            let _ = store.write(&actor, false, |c| {
                if let Some(run) = &run {
                    c.run_launch_failed(&run.id, why)?;
                }
                c.release_claim(&id, false, Some(why))
            });
        }
    };

    // 5. Render the launch spec and write the files the harness reads.
    let cwd_s = cwd.to_string_lossy().to_string();
    let (spec, spec_json) = (|| -> Result<_> {
        if !a.dry_run {
            if let (Some(co), Some(wt)) = (&checkout, &worktree) {
                // The branch is always the issue id: a later session finds the same one.
                ensure_worktree(
                    co,
                    wt,
                    &id,
                    &base,
                    worktree_plan.expect("validated worktree"),
                )?;
                std::fs::create_dir_all(&cwd)?;
            }
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&session_dir)?;
            let installed = crate::skill::install(&cwd, checkout.is_some(), &env.user.skill)?;
            for warning in installed.warnings {
                eprintln!("warning: {warning}");
                warnings.push(warning);
            }
        }
        let epics = store.read(Some(&actor), |c| c.epics(false))?;
        let input = trk_agent::prompt::PromptInput {
            issue: &issue_now,
            epics: &epics,
            project_root: &env.root,
            config: &env.user,
            issue_type: &routing.issue_type,
            type_description: &routing.description,
            type_guidance: routing.guidance.as_deref(),
            agent: &agent,
            worktree: wt_str.as_deref(),
            actor: &actor,
            harness: Some(&hname),
            base: &base,
            verify: &env.user.run.verify,
        };
        let prompts = trk_agent::prompt::render_prompts(&resolved.config, &input, true)?;
        let mut trk_env = BTreeMap::new();
        trk_env.insert("TRK_DIR".to_string(), env.dir_env());
        if let Some(run) = &run {
            trk_env.insert("TRK_RUN_ID".to_string(), run.id.clone());
        }
        if let Some(user_dir) = &env.config.user_path {
            trk_env.insert(
                "TRK_USER_DIR".to_string(),
                user_dir.to_string_lossy().into_owned(),
            );
        }
        let mut briefing = prompts.briefing;
        if let Some(note) = a.note.as_deref() {
            briefing.push_str(&format!("\n\n## One-time prompt note\n\n{note}"));
        }
        let spec = harness::build(LaunchInput {
            issue: &id,
            agent: &agent,
            harness: &hname,
            profile: &profile,
            model: a.model.as_deref(),
            actor: &actor,
            on_behalf_of: Some(&human),
            terminal: &terminal,
            cwd: &cwd_s,
            worktree: wt_str.as_deref(),
            session_dir: &session_dir.to_string_lossy(),
            trk_bin: &trk_bin(),
            trk_env,
            briefing,
            instructions: prompts.instructions,
        })?;
        let mut spec_json = serde_json::to_value(&spec)?;
        if let Some(run) = &run {
            spec_json["run_id"] = json!(run.id);
        }
        spec_json["type"] = json!(routing.issue_type);
        spec_json["routing"] = json!(routing);
        spec_json["templates"] = serde_json::to_value(prompts.sources)?;
        if let Some(guidance) = prompts.guidance {
            spec_json["guidance"] = json!(guidance);
        }
        if !a.dry_run {
            for (path, content) in &spec.files {
                let p = PathBuf::from(path);
                if let Some(d) = p.parent() {
                    std::fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(d)?;
                }
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .create(true)
                    .truncate(false)
                    .mode(0o600)
                    .open(&p)?;
                // Restrict existing files before replacing their contents.
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
                file.set_len(0)?;
                file.write_all(content.as_bytes())?;
                if checkout.is_some()
                    && let Ok(rel) = p.strip_prefix(&cwd)
                {
                    crate::env::git_exclude(&cwd, &format!("/{}", rel.to_string_lossy()));
                }
            }
        }
        Ok((spec, spec_json))
    })()
    .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
    if a.dry_run || a.print {
        return Ok(Out::Data(spec_json));
    }

    // 6. Start.
    if a.foreground {
        let run = run.as_ref().expect("prepared run");
        store.write(&actor, false, |c| c.run_phase(&run.id, "launching"))?;
        let st = foreground_status(&spec.shell_command)
            .inspect_err(|error| undo(&mut store, &format!("launch failed: {error}")))?;
        let released = store.write(&actor, false, |c| {
            c.run_session_ended()?;
            if c.active_claim(&id)?
                .is_some_and(|claim| claim.actor == actor)
            {
                c.release_claim(
                    &id,
                    false,
                    Some(&format!("foreground session exited ({st})")),
                )?;
                Ok(true)
            } else {
                Ok(false)
            }
        })?;
        let message = if released {
            "Its claim ended."
        } else {
            "No active claim belonging to this session remains."
        };
        return Ok(Out::Text(
            format!("{hname} exited ({st}). {message}"),
            json!({"issue": id, "actor": actor, "run_id": run.id, "exit_code": st.code()}),
        ));
    }
    let l = selected.expect("background launch selects a profile");
    let mut vars = BTreeMap::new();
    vars.insert("name", terminal.clone());
    vars.insert("cwd", cwd_s.clone());
    vars.insert("shell_command", spec.shell_command.clone());
    let title = title.as_str();
    vars.insert("title", title.to_owned());
    // This committed boundary precedes every external start. A crash after it is
    // ambiguous even when the launcher returned no address; never retry blindly.
    let run = run.as_ref().expect("prepared run");
    if !store.write(&actor, false, |c| {
        if let Some((name, _, true)) = worker
            && !c.worker_setting(name)?.enabled
        {
            c.release_claim(&id, false, Some("worker stopped before launch"))?;
            return Ok(false);
        }
        if let Some(attempt) = &attempt {
            c.worker_phase(&attempt.id, "launching")
        } else {
            c.run_phase(&run.id, "launching")
        }
    })? {
        return Err(
            Error::new(Code::InvalidState, "worker attempt ended before launch").with_issue(&id),
        );
    }
    let (output, placement) = if l.is_rex() {
        terminal = rex_start(
            env,
            &mut store,
            run,
            &l,
            &cwd,
            RexInput {
                argv: &spec.argv,
                environment: &spec.env,
                session_dir: &session_dir,
                instructions: &spec.instructions,
                briefing: &spec.briefing,
                source_actor: &human,
            },
        )?;
        vars.insert("name", terminal.clone());
        (String::new(), None)
    } else if l.is_herdr() {
        let (address, placement) = match crate::herdr::start(
            title,
            &cwd_s,
            &spec.shell_command,
            !routing.worktree,
            &session_dir,
        ) {
            Ok(launched) => launched,
            Err(failure) => return Err(herdr_launch_error(&mut store, &actor, run, failure)?),
        };
        store.write(&actor, false, |c| {
            if c.active_claim(&id)?
                .is_some_and(|claim| claim.actor == actor)
            {
                c.bind_terminal(&id, &address)?;
            }
            Ok(())
        })?;
        terminal = address;
        vars.insert("name", terminal.clone());
        (String::new(), Some(placement))
    } else {
        let start = l.start.as_deref().expect("validated launcher start");
        let out = match launcher::capture(start, &vars) {
            Ok(out) if out.success => out,
            result => {
                let reason = match result {
                    Ok(out) => out.text,
                    Err(error) => error.to_string(),
                };
                if attempt.is_none() {
                    undo(&mut store, &format!("launch failed: {reason}"));
                } else {
                    let _ = store.write(&actor, false, |c| c.run_launch_failed(&run.id, &reason));
                }
                return Err(
                    Error::new(Code::Internal, format!("launcher start failed: {reason}"))
                        .with_issue(&id)
                        .with_hint(if attempt.is_some() {
                            "worker slot and claim retained: launch ownership is uncertain; inspect the launcher, then release the claim only after confirming no session started"
                        } else {
                            "inspect the launcher configuration before trying again"
                        }),
                );
            }
        };
        let address = l.start_address(&out.stdout).map_err(|error| {
            let _ = store.write(&actor, false, |c| c.run_launch_failed(&run.id, &error.to_string()));
            error.with_issue(&id).with_hint(
                "claim retained to avoid a duplicate launch; inspect the launcher before releasing the claim",
            )
        })?;
        if let Some(address) = address {
            store.write(&actor, false, |c| {
                if c.active_claim(&id)?
                    .is_some_and(|claim| claim.actor == actor)
                {
                    c.bind_terminal(&id, &address)?;
                }
                Ok(())
            })?;
            terminal = address;
            vars.insert("name", terminal.clone());
        }
        (out.text, None)
    };
    if !l.is_rex() {
        store.write(&actor, false, |c| {
            if let Some(attempt) = &attempt {
                c.worker_phase(&attempt.id, "started")
            } else {
                c.run_phase(&run.id, "started")
            }
        })?;
    }
    if let Some(warning) = placement.as_ref().and_then(|p| p.warning()) {
        eprintln!("warning: {warning}");
        warnings.push(warning);
    }
    let mut sent = false;
    if l.is_rex() && hname == "omp" && spec.send_briefing {
        std::thread::sleep(std::time::Duration::from_secs(l.send_delay.unwrap_or(5)));
        let record = store
            .read(None, |c| c.rex_run(&run.id))?
            .expect("started Rex run");
        match crate::rex::send(&record, &delivery("briefing", env.actor()?, &spec.briefing)) {
            Ok(()) => sent = true,
            Err(error) => eprintln!("warning: sending the briefing failed: {error}"),
        }
    }
    if !l.is_rex()
        && spec.send_briefing
        && let Some(send) = &l.send
    {
        std::thread::sleep(std::time::Duration::from_secs(l.send_delay.unwrap_or(5)));
        vars.insert("text", delivery("briefing", env.actor()?, &spec.briefing));
        let (ok, out) = send_with_retry(send, &vars, l.send_retries, l.send_retry_delay)?;
        if !ok {
            eprintln!("warning: sending the briefing failed: {out}");
        }
        sent = ok;
    }
    let mut text = format!(
        "Started {agent_name} ({hname}) on {id} in terminal {terminal}\n  actor    {actor}\n  cwd      {cwd_s}\n  attach   trk attach {id}\n  steer    trk send {id} \"…\"",
    );
    if let Some(placement) = &placement {
        text.push_str(&format!("\n  ui       {}", placement.description()));
    }
    Ok(Out::Text(
        text,
        json!({"issue": id, "run_id": run.id, "agent": agent_name, "harness": hname, "actor": actor, "terminal": terminal,
               "worktree": wt_str, "session_dir": spec.session_dir, "launcher": l.name, "launcher_output": output, "briefing_sent": sent,
               "placement": placement, "type": routing.issue_type, "routing": routing,
               "warnings": warnings}),
    ))
}

/// Session liveness comes from a known local terminal.
pub fn session_alive(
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
    let Some(launcher) = launcher::for_claim(env, claim.launcher.as_deref())? else {
        return Ok(None);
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
struct RunStatus {
    #[serde(flatten)]
    run: RunView,
    session_alive: Option<bool>,
    terminal_presence: Option<bool>,
    harness_ready: Option<bool>,
    claim_authority: &'static str,
    recovery: Option<String>,
    diagnostics: Option<crate::run_status::RunStatus>,
}

pub fn sessions(env: &Env) -> Result<Out> {
    let store = env.store()?;
    let now = store.now();
    let runs = store
        .read(None, |c| c.runs())?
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
            let (terminal_presence, harness_ready, recovery, session_alive) = if let Some(status) =
                &diagnostics
            {
                let verified = status.record.omp.is_some()
                    || store.read(None, |c| Ok(c.host_binding(&status.record.id)?.is_some()))?;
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
        .collect::<Result<Vec<_>>>()?;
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
            r.run.claim.run_id.clone().unwrap_or_default(),
            r.run.claim.launcher.clone().unwrap_or_default(),
            r.run.state.to_string(),
            match r.run.waiting.as_ref().filter(|w| w.check.is_some()) {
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
            r.run.claim.lease_until.clone().unwrap_or_default(),
            match r.terminal_presence {
                Some(true) => "terminal restored".into(),
                Some(false) => "disconnected".into(),
                None => "unknown".into(),
            },
            match r.harness_ready {
                Some(true) => "ready".into(),
                Some(false) | None => "agent unverified".into(),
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
pub fn history(env: &Env, id: &str) -> Result<Out> {
    let store = env.store()?;
    let runs = store.read(None, |c| {
        c.run_history(id)?
            .into_iter()
            .map(|record| crate::run_status::inspect(env, c, record))
            .collect::<Result<Vec<_>>>()
    })?;
    let mut table = comfy_table::Table::new();
    table.load_style(comfy_table::presets::NOTHING);
    table.set_header([
        "RUN",
        "LAUNCHER",
        "PHASE",
        "CLAIM",
        "WAIT REASON",
        "TERMINAL",
        "AGENT",
        "DELIVERY",
        "OUTCOME",
        "RECOVERY",
    ]);
    for status in &runs {
        table.add_row([
            status.record.id.clone(),
            status.record.launcher.clone().unwrap_or_default(),
            status.record.phase.clone(),
            status.claim_authority.to_string(),
            status
                .waiting
                .as_ref()
                .and_then(|w| w.reason.clone())
                .unwrap_or_default(),
            match status.terminal_presence {
                Some(true) => "terminal restored",
                Some(false) => "disconnected",
                None => "unknown",
            }
            .into(),
            match status.harness_ready {
                Some(true) => "verified",
                _ => "agent unverified",
            }
            .into(),
            status.delivery["inbox"]
                .as_array()
                .and_then(|messages| messages.last())
                .and_then(|message| message["state"].as_str())
                .or_else(|| status.delivery["wake"]["status"].as_str())
                .unwrap_or("unknown")
                .to_string(),
            status.record.outcome.clone().unwrap_or_default(),
            status.recovery.clone().unwrap_or_default(),
        ]);
    }
    let text = if runs.is_empty() {
        "no managed runs".into()
    } else {
        table.to_string()
    };
    Ok(Out::Text(text, json!(runs)))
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

pub fn attach(env: &Env, id: &str) -> Result<Out> {
    attach_run(env, id, None)
}

pub fn attach_run(env: &Env, id: &str, run_id: Option<&str>) -> Result<Out> {
    let (id, run_id, terminal, l) = if let Some(run_id) = run_id {
        let (id, record) = env.store()?.read(None, |c| {
            let id = c.resolve_id(id)?;
            let record = c.run_record(run_id)?;
            if record.issue_id != id {
                return Err(Error::new(
                    Code::BadArgs,
                    "run does not belong to the requested issue",
                ));
            }
            Ok((id, record))
        })?;
        let launcher = launcher::for_claim(env, record.launcher.as_deref())?.ok_or_else(|| {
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
            claim.terminal.expect("filtered terminal"),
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
        return Ok(Out::Silent(
            json!({"issue": id, "run_id": run_id, "launcher": l.name, "terminal": name, "inspection_only": true}),
        ));
    }
    if !l.focus(name)?
        && let Some((false, _)) = l.operation(l.attach.as_deref(), name, None, true)?
    {
        return Err(Error::new(Code::Internal, format!("attach to {name} failed")).with_issue(&id));
    }
    Ok(Out::Silent(
        json!({"issue": id, "run_id": run_id, "launcher": l.name, "terminal": name, "inspection_only": true}),
    ))
}

pub(crate) fn inbox_messages(env: &Env, id: &str) -> Result<Out> {
    env.store()?.read(None, |c| {
        let id = c.resolve_id(id)?;
        let run = c
            .latest_claim(&id)?
            .and_then(|claim| claim.run_id)
            .ok_or_else(|| Error::new(Code::NotFound, "issue has no latest managed run"))?;
        Ok(Out::Data(
            json!({"issue":id,"run_id":run,"messages":c.inbox_messages(&run)?}),
        ))
    })
}

/// Restoration is human-requested cleanup, not another execution grant.
pub(crate) fn restore_host(env: &Env, id: &str) -> Result<Out> {
    if ActorId::parse(env.actor()?)?.is_agent() {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may request a managed host restore",
        ));
    }
    let (id, claim, launcher) = terminal_of(env, id)?;
    let run = claim
        .run_id
        .as_deref()
        .ok_or_else(unsupported_rex_harness)?;
    if !launcher.is_rex() || !crate::inbox::ready(env, run)? {
        return Err(unsupported_rex_harness());
    }
    let binding = env.store()?.write(env.actor()?, false, |c| {
        let binding = c.host_binding(run)?.ok_or_else(unsupported_rex_harness)?;
        c.inbox_revoke(run, "human-requested host restore")?;
        Ok(binding)
    })?;
    // Revocation has committed. A signal is cleanup only; a failed signal never
    // restores these grants or claims that an external effect was cancelled.
    if trk_core::system::process_identity(binding.pid)
        .is_none_or(|process| process.birth != binding.birth)
    {
        return Err(Error::new(
            Code::InvalidState,
            "host changed after revocation; no restore signal sent",
        )
        .with_hint("inspect trk sessions; revoked instructions were not rearmed"));
    }
    let pid = i32::try_from(binding.pid)
        .map_err(|_| Error::new(Code::InvalidState, "invalid host process identity"))?;
    if unsafe { libc::kill(pid, libc::SIGUSR1) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(Out::Text(
        "host restore requested; old grants revoked. Wait for a new ready instance, then explicitly send or resume new work.".into(),
        json!({"issue":id,"run_id":run,"instance_id":binding.instance_id,
            "restore_requested":true,"grants_revoked":true,"completed":false}),
    ))
}

pub fn send(env: &Env, id: &str, text: &str) -> Result<Out> {
    let (id, claim, l) = terminal_of(env, id)?;
    if let Some(record) = direct_rex(env, claim.run_id.as_deref())? {
        crate::rex::send(&record, &delivery("trk-send", env.actor()?, text))?;
        return Ok(Out::Text(
            format!("sent to {}", claim.terminal.as_deref().unwrap_or_default()),
            json!({"issue":id,"run_id":record.run_id,"terminal":record.block_id,"delivered":true}),
        ));
    }
    if l.is_rex() {
        let run_id = claim
            .run_id
            .as_deref()
            .ok_or_else(unsupported_rex_harness)?;
        if !crate::inbox::ready(env, run_id)? {
            return Err(unsupported_rex_harness());
        }
        let message = env.store()?.write(env.actor()?, false, |c| {
            c.inbox_enqueue(run_id, "trk-send", env.actor()?, text)
        })?;
        return Ok(Out::Text(
            format!(
                "queued {} for run {run_id}; not acknowledged or completed",
                message.grant.message_id
            ),
            json!({"issue":id,"run_id":run_id,"message_id":message.grant.message_id,
                "delivery":"queued","acknowledged":false,"completed":false}),
        ));
    }
    let name = claim.terminal.expect("filtered terminal");
    let Some(tmpl) = l.send.as_deref().filter(|tmpl| !tmpl.is_empty()) else {
        return Ok(Out::Silent(
            json!({"issue": id, "terminal": name, "supported": false}),
        ));
    };
    let mut vars = BTreeMap::new();
    vars.insert("name", name.clone());
    vars.insert("text", delivery("trk-send", env.actor()?, text));
    let (ok, out) = send_with_retry(tmpl, &vars, l.send_retries, l.send_retry_delay)?;
    if !ok {
        return Err(
            Error::new(Code::Internal, format!("send to {name} failed: {out}")).with_issue(&id),
        );
    }
    Ok(Out::Text(
        format!("sent to {name}"),
        json!({"issue": id, "terminal": name, "output": out}),
    ))
}

pub fn resume(env: &Env, id: &str, message: &str) -> Result<Out> {
    let actor = env.actor()?.to_string();
    if ActorId::parse(&actor)?.is_agent() {
        return Err(Error::new(Code::NotPermitted, "only a human may authorize trk resume")
            .with_issue(id)
            .with_hint("ask the human to run `trk resume <ID> \"resume instructions\"`; the original agent may report an eligible genuine chat reply with `trk resume <ID> --chat-reply --message \"reply\"`"));
    }
    let message = message.trim();
    if message.is_empty() {
        return Err(trk_core::error::bad_args("resume needs a nonempty message"));
    }
    crate::check::with_queue_lock(env, || {
        let mut store = env.store()?;
        let (id, revision, previous) = store.read(None, |c| {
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
            let previous = c.session_claim(&id)?;
            Ok((id.clone(), c.issue_revision(&id)?, previous))
        })?;
        let unavailable = || {
            Error::new(Code::InvalidState, format!("{id}: original waiting session is absent, not live locally, or cannot receive instructions"))
                .with_issue(&id)
                .with_hint(format!("if the original session is gone, a human must run `trk reopen {id} -m \"start a replacement\"` then `trk run {id}`; otherwise restore local session/terminal/send access and retry resume"))
        };
        let previous = previous.ok_or_else(unavailable)?;
        if !ActorId::parse(&previous.actor)?.is_agent()
            || previous
                .terminal
                .as_deref()
                .is_none_or(|name| name.trim().is_empty())
        {
            return Err(unavailable());
        }
        let launcher = session_launcher(env, &previous)?.ok_or_else(unavailable)?;
        let session = live_waiting_session(env, &previous, launcher).ok_or_else(unavailable)?;
        let instructions = format!(
            "Human-authorized resume for {id}. Your original session's claim has been restored with a fresh lease. \
             Continue using the issue's notes and these human instructions. End this turn with close, wait, or release as appropriate. \
             This manual resume does not consume or reset the automatic failed-condition wake budget.\n\n{message}"
        );
        let (claim, queued) = store.write(&actor, false, |c| {
            let claim = c.resume(&id, previous.id, revision, message)?;
            let queued = session.enqueue(c, "human-resume", &actor, &instructions)?;
            Ok((claim, queued))
        })?;
        if let Some(queued) = queued {
            return Ok(Out::Text(
                format!("resumed {id}; instructions queued, not acknowledged or completed"),
                json!({"issue":id,"actor":claim.actor,"terminal":claim.terminal,
                    "claim":claim.id,"resumed_from":previous.id,"message":message,
                    "run_id":queued.grant.run_id,"message_id":queued.grant.message_id,
                    "delivery":"queued","delivered":false,"acknowledged":false,"completed":false}),
            ));
        }
        if let Err(error) = session.send("human-resume", &actor, &instructions) {
            let reopened = store.write(&actor, false, |c| {
                c.resume_failed(&id, claim.id, &error.to_string())
            })?;
            return Err(Error::new(Code::Internal, format!("resume delivery failed: {error}"))
                .with_issue(&id)
                .with_detail("claim", claim.id)
                .with_detail("reopened", reopened)
                .with_hint(if reopened {
                    format!("the restored claim ended; a human may run `trk run {id}`")
                } else {
                    format!("the restored claim changed; inspect `trk show {id}` before further action")
                }));
        }
        store.write(&actor, false, |c| c.resume_delivered(&id, claim.id))?;
        Ok(Out::Text(
            format!("resumed {id} in {}", session.terminal),
            json!({"issue": id, "actor": claim.actor, "terminal": claim.terminal,
                   "claim": claim.id, "resumed_from": previous.id, "message": message,
                   "delivered": true}),
        ))
    })
}
/// A live original waiting session, selected before restoring its claim.
pub struct WaitingSession {
    pub claim: i64,
    terminal: String,
    launcher: Launcher,
    inbox: Option<(String, String)>,
    rex: Option<trk_core::rex::RexRun>,
}

impl WaitingSession {
    /// Called in the SAME transaction as claim restoration. An instance change
    /// must not redirect a wake selected for the old live consumer.
    pub(crate) fn enqueue(
        &self,
        c: &trk_core::Ctx<'_>,
        source: &str,
        actor: &str,
        text: &str,
    ) -> Result<Option<trk_core::inbox::InboxMessage>> {
        let Some((run, instance)) = &self.inbox else {
            return Ok(None);
        };
        if c.host_binding(run)?
            .is_none_or(|host| host.instance_id != *instance)
        {
            return Err(Error::new(
                Code::InvalidState,
                "waiting run's harness instance changed before enqueue",
            ));
        }
        c.inbox_enqueue(run, source, actor, text).map(Some)
    }

    pub fn send(&self, source: &str, actor: &str, text: &str) -> Result<()> {
        if self.inbox.is_some() {
            return Err(Error::new(
                Code::NotPermitted,
                "Pi-host delivery requires an atomic inbox intent; terminal send is forbidden",
            ));
        }
        if let Some(record) = &self.rex {
            return crate::rex::send(record, &delivery(source, actor, text));
        }
        let mut vars = BTreeMap::new();
        vars.insert("name", self.terminal.clone());
        vars.insert("text", delivery(source, actor, text));
        let (ok, out) = send_with_retry(
            self.launcher.send.as_deref().expect("validated send route"),
            &vars,
            self.launcher.send_retries,
            self.launcher.send_retry_delay,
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
    pub fn deliver(
        &self,
        issue: &str,
        source: &str,
        actor: &str,
        text: &str,
    ) -> std::result::Result<(), WakeDisposition> {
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
        self.send(source, actor, text)
            .map_err(|error| wake_problem(issue, WakeStatus::DeliveryFailed, error.to_string()))
    }
}

fn waiting_claim(env: &Env, issue: &str) -> Result<Option<Claim>> {
    env.store()?.read(None, |c| {
        Ok(c.latest_claim(issue)?
            .filter(|claim| claim.release_reason.as_deref() == Some("waiting")))
    })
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
    let issue = &claim.issue_id;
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
            if record.harness.as_deref() == Some("omp") && record.omp.is_none() {
                record.rex
            } else {
                None
            },
        )
    })
}

fn session_launcher(env: &Env, claim: &Claim) -> Result<Option<Launcher>> {
    if direct_rex(env, claim.run_id.as_deref())?.is_some() {
        return Ok(Some(Launcher {
            name: claim.launcher.clone(),
            driver: Some("rex".into()),
            ..Default::default()
        }));
    }
    launcher::for_claim(env, claim.launcher.as_deref())
}

fn routed_session(
    env: &Env,
    claim: &Claim,
    launcher: Launcher,
    name: &str,
) -> std::result::Result<WaitingSession, WakeDisposition> {
    let issue = &claim.issue_id;
    if launcher.is_rex()
        && let Some(record) = direct_rex(env, claim.run_id.as_deref())
            .map_err(|error| wake_problem(issue, WakeStatus::SendUnavailable, error.to_string()))?
    {
        match crate::rex::alive(&record) {
            Some(true) => {}
            Some(false) => {
                return Err(wake_problem(
                    issue,
                    WakeStatus::GoneTerminal,
                    "The owned Rex block is gone.",
                ));
            }
            None => {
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
            inbox: None,
            rex: Some(record),
        });
    }
    if launcher.is_rex() {
        let binding = (|| -> Result<_> {
            let run = claim
                .run_id
                .as_deref()
                .ok_or_else(unsupported_rex_harness)?;
            if !crate::inbox::ready(env, run)? {
                return Err(unsupported_rex_harness());
            }
            env.store()?
                .read(None, |c| c.host_binding(run))?
                .ok_or_else(unsupported_rex_harness)
        })()
        .map_err(|error| wake_problem(issue, WakeStatus::SendUnavailable, error.to_string()))?;
        return Ok(WaitingSession {
            claim: claim.id,
            terminal: name.to_owned(),
            launcher,
            inbox: Some((binding.run_id, binding.instance_id)),
            rex: None,
        });
    }
    if launcher.send.as_ref().is_none_or(|send| send.is_empty()) {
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
        inbox: None,
        rex: None,
    })
}

fn live_waiting_session(env: &Env, claim: &Claim, launcher: Launcher) -> Option<WaitingSession> {
    routed_session(env, claim, launcher, session_terminal(claim).ok()?).ok()
}

pub fn waiting_session(
    env: &Env,
    issue: &str,
) -> Result<std::result::Result<WaitingSession, WakeDisposition>> {
    let Some(claim) = waiting_claim(env, issue)? else {
        return Ok(Err(wake_problem(
            issue,
            WakeStatus::MissingTerminal,
            "There is no latest claim that ended for this wait; older sessions are not eligible.",
        )));
    };
    // Diagnose claim metadata before launcher resolution, without falling back
    // to an older claim or the currently configured default launcher.
    let name = match session_terminal(&claim) {
        Ok(name) => name,
        Err(problem) => return Ok(Err(problem)),
    };
    let launcher = match session_launcher(env, &claim) {
        Ok(Some(launcher)) => launcher,
        Ok(None) => {
            return Ok(Err(wake_problem(
                issue,
                WakeStatus::LauncherUnavailable,
                "The latest waiting claim has no pinned launcher profile.",
            )));
        }
        Err(error) => {
            return Ok(Err(wake_problem(
                issue,
                WakeStatus::LauncherUnavailable,
                error.to_string(),
            )));
        }
    };
    Ok(routed_session(env, &claim, launcher, name))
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
    if let Some(launcher) = launcher::for_claim(env, claim.launcher.as_deref())?
        && launcher.is_herdr()
    {
        launcher.rename(env, &claim, name, &format!("[closed] {title}"))?;
    }
    Ok(())
}

/// Best-effort UI update and notification to the session that left an issue waiting.
///
/// The waiting claim is historical by design: waiting ends its claim,
/// so looking up the active claim could steer a replacement session instead.
pub fn notify_waiting_session(env: &Env, issue: &str, text: &str, closed: bool) -> Result<()> {
    let Some(claim) = waiting_claim(env, issue)? else {
        return Ok(());
    };
    let Some(name) = claim
        .terminal
        .as_deref()
        .filter(|name| !name.trim().is_empty())
    else {
        return Ok(());
    };
    let Some(launcher) = session_launcher(env, &claim)? else {
        return Ok(());
    };
    // Renaming is independent of agent liveness and message delivery.
    if closed {
        let title = env.store()?.read(None, |c| Ok(c.issue(issue)?.title))?;
        let _ = launcher.rename(env, &claim, name, &format!("[closed] {title}"));
    }
    // Pi-host observes revocation without injecting an informational prompt.
    // Direct OMP follows the legacy best-effort notification contract.
    if (!launcher.is_rex() || direct_rex(env, claim.run_id.as_deref())?.is_some())
        && let Some(session) = live_waiting_session(env, &claim, launcher)
    {
        session.send("condition-notification", env.actor()?, text)?;
    }
    Ok(())
}

/// Release claims whose terminal is known to be gone, recording it as a note.
pub fn reap(env: &Env) -> Result<Out> {
    let actor = env.actor()?.to_string();
    let mut store = env.store()?;
    let runs = store.read(None, |c| c.runs())?;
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
