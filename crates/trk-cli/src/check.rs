//! `trk queue run`: dispatch compatible accepted gates under one coordinator.
//!
//! Manual waits never execute. Exact durable observations are applied separately
//! from completion evidence and claim-bound follow-up delivery.

mod continuation;
pub(crate) use continuation::continue_worker;
mod dispatch;
mod gate;
pub(crate) mod lifecycle;
mod restart;
mod schedule;
pub(crate) mod scheduler;
mod view;
mod watch;

pub(crate) use schedule::{admission_state, locks, schedule};
pub(crate) use view::CheckView;
use view::{CheckExecution, CheckOutcome, CheckPreview};

use restart::Executable;
pub(crate) use restart::{inherited_file, resume};

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};
use serde_json::{Value, json};
use trk_core::config::parse_duration;
use trk_core::error::{Code, Error, Result};
use trk_core::execution::{Execution, Kind};
use trk_core::gate::GateOutcome;
use trk_core::model::{ActorId, Issue, OnPass, State};
use trk_core::ops::{CheckResult, CheckRun};
use trk_core::system::{Liveness, group_liveness, hostname};
use trk_core::waits::GateEvidence;
use trk_core::wake::{WakeDisposition, WakeStatus};

use crate::env::Env;
use crate::render::{Out, Renderer, until};

pub(crate) struct CheckArgs {
    pub id: Option<String>,
    pub all: bool,
    /// `Some(None)`: watch with the default maximum idle/GC interval.
    #[allow(
        clippy::option_option,
        reason = "mirror the CLI's absent, bare and valued --watch forms"
    )]
    pub watch: Option<Option<String>>,
    pub dry_run: bool,
    pub no_gc: bool,
}

const WATCH_PAUSE: &str = "30s";

/// One coordinator excludes competing passes, manual restoration and GC.
struct Coordinator<'a> {
    env: &'a Env,
    actor: String,
    pid: i64,
    admitted_at: String,
    release_attempted: bool,
}

/// One independently fenced execution, including its spawn barrier and group.
struct Lock<'a> {
    coordinator: &'a Coordinator<'a>,
    execution: Execution,
    child: Option<Child>,
    release_attempted: bool,
    #[cfg(test)]
    after_authorization: Option<Box<dyn FnOnce(u32) + Send>>,
}

impl Coordinator<'_> {
    fn admitted(&self, c: &trk_core::Ctx<'_>) -> Result<()> {
        if c.check_lock()?.is_none_or(|(pid, host, at, _)| {
            pid != self.pid || host.as_deref() != hostname() || at != self.admitted_at
        }) {
            return Err(Error::new(Code::Busy, "queue admission changed"));
        }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        self.release_attempted = true;
        cleanup(|| {
            self.env.store()?.write(&self.actor, false, |c| {
                self.admitted(c)?;
                c.check_lock_release(self.pid)
            })
        })
    }
}

impl Drop for Coordinator<'_> {
    fn drop(&mut self) {
        if !self.release_attempted
            && let Err(error) = self.release()
        {
            eprintln!("trk queue: {error}");
        }
    }
}

impl<'a> Lock<'a> {
    fn new(coordinator: &'a Coordinator<'a>, execution: Execution) -> Self {
        Self {
            coordinator,
            execution,
            child: None,
            release_attempted: false,
            #[cfg(test)]
            after_authorization: None,
        }
    }

    fn start_checked(
        &mut self,
        cmd: &mut Command,
        attempt: &str,
        deadline: Instant,
        interrupt: &Interrupt,
    ) -> std::io::Result<bool> {
        if Instant::now() >= deadline {
            return Ok(false);
        }
        let child = self.child.insert(cmd.spawn()?);
        let pgid = i64::from(child.id());
        let identity = trk_core::system::process_identity(pgid)
            .ok_or_else(|| std::io::Error::other("cannot establish gate child birth"))?;
        // The shell waits on stdin. A crash before this commit closes the pipe
        // without authorizing any check side effects; afterwards recovery sees
        // the group even if this runner is killed before writing the token.
        self.coordinator
            .env
            .store()
            .and_then(|mut s| {
                s.conn().pragma_update(None, "synchronous", "FULL")?;
                s.write(&self.coordinator.actor, false, |c| {
                    self.coordinator.admitted(c)?;
                    self.execution.authorize(c, attempt, &identity)
                })
            })
            .map_err(std::io::Error::other)?;
        #[cfg(test)]
        if let Some(hook) = self.after_authorization.take() {
            hook(child.id());
        }
        // Authorization may have waited on SQLite. Never release the barrier
        // using a budget sampled before that transaction.
        interrupt.check()?;
        if Instant::now() >= deadline {
            return Ok(false);
        }
        child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("gate authorization pipe missing"))?
            .write_all(b"run\n")?;
        Ok(true)
    }

    fn finish(&mut self) -> std::io::Result<()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let pgid = child.id();
        let group = Pid::from_child(child);
        // A group can already be gone. Only the liveness probe below
        // authorizes releasing the durable lock, never the signal result.
        let _ = kill_process_group(group, Signal::TERM);
        let grace = Instant::now();
        loop {
            child.try_wait()?;
            if !group_alive(i64::from(pgid)) {
                break;
            }
            if grace.elapsed() >= Duration::from_secs(2) {
                let _ = kill_process_group(group, Signal::KILL);
            }
            // If cleanup cannot establish safety, leave the durable lock for
            // recovery instead of ever starting another check.
            if grace.elapsed() >= Duration::from_secs(5) {
                return Err(std::io::Error::other("gate process group did not stop"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        child.wait()?;
        self.coordinator
            .env
            .store()
            .and_then(|mut s| {
                s.write(&self.coordinator.actor, false, |c| {
                    self.coordinator.admitted(c)?;
                    self.execution.child_stopped(c, i64::from(pgid))
                })
            })
            .map_err(std::io::Error::other)?;
        self.child = None;
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        if self.release_attempted {
            return Ok(());
        }
        self.release_attempted = true;
        cleanup(|| {
            self.finish()?;
            self.coordinator
                .env
                .store()?
                .write(&self.coordinator.actor, false, |c| {
                    self.coordinator.admitted(c)?;
                    self.execution.release(c)
                })
        })
    }
}

fn cleanup(mut release: impl FnMut() -> Result<()>) -> Result<()> {
    let mut backoff = Duration::from_millis(100);
    for attempt in 0..3 {
        let result = release();
        match result {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 2 => {
                eprintln!("trk queue: retrying queue cleanup in {backoff:?}: {error}");
                std::thread::sleep(backoff);
                backoff *= 2;
            }
            Err(error) => {
                return Err(Error::new(
                    Code::Internal,
                    format!("could not release waiting queue ownership: {error}"),
                )
                .with_detail("queue_lock_release_failed", true)
                .with_hint(
                    "stop the runner; ownership is retained until its gate process group is gone",
                ));
            }
        }
    }
    unreachable!()
}

impl Drop for Lock<'_> {
    fn drop(&mut self) {
        if !self.release_attempted
            && let Err(error) = self.release()
        {
            eprintln!("trk queue: {error}");
        }
    }
}

/// A missing birth probe is not proof of death. The group is an independent
/// witness: descendants can survive both the coordinator and their leader.
fn stopped(execution: &Execution) -> bool {
    use trk_core::system::{process_identity, process_liveness};
    let owner = &execution.owner;
    hostname() == Some(owner.host.as_str())
        && (process_liveness(owner.pid) == Liveness::Gone
            || process_identity(owner.pid).is_some_and(|p| p.birth != owner.birth))
        && !execution.pgid.is_some_and(group_alive)
}

/// Take the lock only when the previous runner and its group are gone, or this
/// coordinator owns an abandoned row with no surviving group.
/// Unknown hosts or liveness failures conservatively retain ownership.
fn lock<'a>(env: &'a Env, actor: &str) -> Result<std::result::Result<Coordinator<'a>, Value>> {
    let pid = i64::from(std::process::id());
    let host = hostname();
    let mut store = env.store()?;
    loop {
        let (previous, executions) =
            store.read(None, |c| Ok((c.check_lock()?, c.executions()?)))?;
        // Liveness probes may run ps. Never hold the SQLite writer while
        // waiting for an external command, even during stale-lock recovery.
        if let Some((p, h, started, pgid)) = &previous {
            let here = host.is_some() && h.as_deref() == host;
            if !here || (*p != pid && holder_alive(*p, started)) || pgid.is_some_and(group_alive) {
                return Ok(Err(json!({
                    "pid": p, "host": h, "started_at": started, "pgid": pgid, "executions": executions,
                })));
            }
        }
        let mut stale = Vec::new();
        for execution in &executions {
            if execution.phase == "reconcile" || execution.owner.kind == Kind::Send {
                continue;
            }
            if execution.uncertain() || !stopped(execution) {
                // A dead coordinator can leave more than one live group.
                // Keep the blocking identity and report all durable holders.
                let mut holder = json!(execution);
                holder["executions"] = json!(executions);
                return Ok(Err(holder));
            }
            stale.push(execution);
        }
        let taken = store.write(actor, false, |c| {
            if c.check_lock()? != previous {
                return Ok(None);
            }
            for execution in &stale {
                c.recover_execution(execution, false)?;
            }
            c.check_lock_take(pid, host)?;
            Ok(c.check_lock()?.map(|(_, _, started, _)| started))
        })?;
        if let Some(admitted_at) = taken {
            return Ok(Ok(Coordinator {
                env,
                actor: actor.to_string(),
                pid,
                admitted_at,
                release_attempted: false,
            }));
        }
    }
}

// The durable lock can recover an abandoned row from its own PID. A server
// resume and a scheduled pass share that PID, so exclude them through release.
static LOCAL_QUEUE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Human and chat resume serialize claim restoration with gate subprocesses.
pub(crate) fn with_queue_lock<T>(env: &Env, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let _guard = LOCAL_QUEUE.try_lock().map_err(|_| {
        Error::new(Code::Busy, "waiting queue is busy; resume refused")
            .with_hint("wait for the in-flight gate or resume to finish before retrying")
    })?;
    let actor = env.actor()?.to_string();
    let mut lock = lock(env, &actor)?.map_err(|holder| {
        Error::new(Code::InvalidState, "waiting queue is busy; resume refused")
            .with_detail("holder", holder)
            .with_hint("wait for the in-flight gate and retry `trk resume`; for a stale holder, ask a human to inspect it and run `trk queue unlock`")
    })?;
    let result = f();
    lock.release()?;
    result
}

/// Serialize GC with gates, not with unrelated database writers. Previews
/// inspect ownership without persisting a lock or keeping a transaction open.
pub(crate) fn with_gc_lock<T>(
    env: &Env,
    dry_run: bool,
    f: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let actor = env.actor()?.to_string();
    let busy = |holder| {
        Error::new(Code::InvalidState, "waiting queue is busy; gc refused")
            .with_detail("holder", holder)
            .with_hint("wait for the in-flight gate and retry `trk gc`; for a stale holder, ask a human to inspect it and run `trk queue unlock`")
    };
    if dry_run {
        let host = hostname();
        let previous = env
            .store()?
            .read(None, |c: &trk_core::Ctx<'_>| c.check_lock())?;
        if let Some((pid, holder_host, started, pgid)) = previous
            && (host.is_none()
                || holder_host.as_deref() != host
                || holder_alive(pid, &started)
                || pgid.is_some_and(group_alive))
        {
            return Err(busy(json!({
                "pid": pid, "host": holder_host, "started_at": started, "pgid": pgid,
            })));
        }
        return f();
    }
    let _guard = LOCAL_QUEUE
        .try_lock()
        .map_err(|_| busy(json!({"pid":std::process::id()})))?;
    let mut lock = lock(env, &actor)?.map_err(busy)?;
    let result = f();
    lock.release()?;
    result
}

fn holder_alive(pid: i64, started: &str) -> bool {
    trk_core::system::process_started_before(pid, started)
}

pub(crate) fn group_alive(pgid: i64) -> bool {
    match group_liveness(pgid) {
        Liveness::Gone => return false,
        Liveness::Unknown => return true,
        Liveness::Alive => {}
    }
    // Orphaned zombies cannot execute side effects, but kill(0) still sees
    // them on systems whose init does not promptly reap adopted descendants.
    let Ok(out) = Command::new("ps").args(["-axo", "pgid=,stat="]).output() else {
        return true;
    };
    if !out.status.success() {
        return true;
    }
    let mut zombies = false;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let mut fields = line.split_whitespace();
        if fields.next().and_then(|s| s.parse::<i64>().ok()) == Some(pgid) {
            if !fields.next().is_some_and(|s| s.starts_with('Z')) {
                return true;
            }
            zombies = true;
        }
    }
    // A truncated/empty process listing isn't evidence that the group exited.
    !zombies && group_liveness(pgid) != Liveness::Gone
}

/// Signal handlers only set a flag; ordinary control flow owns all cleanup.
struct Interrupt {
    signal: Arc<AtomicUsize>,
    server_signal: Option<Arc<AtomicUsize>>,
    handlers: Vec<signal_hook::SigId>,
}

impl Interrupt {
    fn new() -> std::io::Result<Self> {
        let mut interrupt = Self {
            signal: Arc::new(AtomicUsize::new(0)),
            server_signal: None,
            handlers: Vec::with_capacity(3),
        };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            interrupt.handlers.push(signal_hook::flag::register_usize(
                signal,
                Arc::clone(&interrupt.signal),
                usize::try_from(signal).map_err(std::io::Error::other)?,
            )?);
        }
        Ok(interrupt)
    }

    fn check(&self) -> std::io::Result<()> {
        if crate::fixture_lifetime::ended() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "queue runner's integration fixture ended",
            ));
        }
        let signal = self.signal.load(Ordering::Relaxed);
        let server = self
            .server_signal
            .as_ref()
            .map_or(0, |s| s.load(Ordering::Relaxed));
        match if signal == 0 { server } else { signal } {
            0 => Ok(()),
            signal => Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                format!("queue runner interrupted by signal {signal}"),
            )),
        }
    }
}

impl Drop for Interrupt {
    fn drop(&mut self) {
        for handler in self.handlers.drain(..) {
            signal_hook::low_level::unregister(handler);
        }
    }
}

#[derive(Default)]
struct Pass {
    results: Vec<CheckView>,
    gc: Option<Value>,
}

/// Cleanup is advisory and separate from recording gate outcomes. Real passes
/// already own the queue lock; previews only inspect queue ownership.
fn sweep(env: &Env, a: &CheckArgs, drain: Option<&crate::server::drain::Drain>) -> Option<Value> {
    if a.id.is_some() || a.no_gc || !env.user.check.gc {
        return None;
    }
    let collect = || {
        crate::gc::collect(
            env,
            &[],
            a.dry_run,
            false,
            Some(&env.user.check.gc_grace),
            true,
        )
    };
    let result = if a.dry_run {
        with_gc_lock(env, true, collect)
    } else if let Some(drain) = drain {
        drain.with_launcher(collect)
    } else {
        collect()
    };
    let data = result.unwrap_or_else(
        |error| json!({"dry_run": a.dry_run, "issues": [], "errors": [error.to_string()]}),
    );
    if data["issues"].as_array().is_some_and(|v| !v.is_empty())
        || data["errors"].as_array().is_some_and(|v| !v.is_empty())
    {
        Some(data)
    } else {
        None
    }
}

fn gc_lines(gc: Option<&Value>, seen_skips: &mut HashSet<String>, r: &Renderer) -> Vec<String> {
    let mut lines = Vec::new();
    let Some(gc) = gc else { return lines };
    if let Some(issues) = gc["issues"].as_array() {
        for issue in issues {
            let id = issue["id"].as_str().unwrap_or_default();
            let removed: Vec<_> = ["session", "session_dir", "worktree", "branch"]
                .into_iter()
                .filter(|resource| issue[*resource]["status"] == "removed")
                .collect();
            if !removed.is_empty() {
                lines.push(format!(
                    "{}  {} {}",
                    r.issue_id(id),
                    if gc["dry_run"] == true {
                        r.activity("gc: would remove")
                    } else {
                        r.ready("gc: removed")
                    },
                    removed.join(", "),
                ));
            }
            if !seen_skips.contains(id) {
                let reasons = ["session", "session_dir", "worktree", "branch"]
                    .into_iter()
                    .filter(|resource| issue[*resource]["status"] == "skipped")
                    .map(|resource| {
                        format!(
                            "{resource}: {}",
                            issue[resource]["reason"].as_str().unwrap_or_default()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("; ");
                if !reasons.is_empty() {
                    seen_skips.insert(id.to_owned());
                    if removed.is_empty() {
                        lines.push(format!(
                            "{}  {} {reasons}",
                            r.issue_id(id),
                            r.warning("gc: skipped")
                        ));
                    } else if let Some(line) = lines.last_mut() {
                        let _ = write!(line, "; {} {reasons}", r.warning("skipped"));
                    }
                }
            }
        }
    }
    if let Some(errors) = gc["errors"].as_array() {
        for error in errors.iter().filter_map(Value::as_str) {
            lines.push(r.warning(&format!("gc: {error} (will retry on the next pass)")));
        }
    }
    lines
}

/// One pass over the queue. `Err(holder)` in the inner result means another
/// `trk queue run` is running.
fn pass(
    env: &Env,
    a: &CheckArgs,
    interrupt: &Interrupt,
    executable: Option<&Executable>,
    completed: &[CheckView],
    collect_gc: bool,
    progress: Option<&mut dispatch::Progress<'_>>,
) -> Result<std::result::Result<Pass, Value>> {
    // Snapshot the queue only after ownership: a resume may have completed
    // between an earlier snapshot and lock acquisition.
    let _guard = if a.dry_run {
        None
    } else {
        match LOCAL_QUEUE.try_lock() {
            Ok(guard) => Some(guard),
            Err(std::sync::TryLockError::WouldBlock) => {
                return Ok(Err(
                    json!({"pid": std::process::id(), "host": hostname(), "resuming": true}),
                ));
            }
            Err(std::sync::TryLockError::Poisoned(error)) => Some(error.into_inner()),
        }
    };
    let mut queue_lock = if a.dry_run {
        None
    } else {
        interrupt.check()?;
        match lock(env, env.actor()?)? {
            Ok(l) => Some(l),
            Err(holder) => return Ok(Err(holder)),
        }
    };
    let in_server = progress.as_ref().is_some_and(|p| p.watch.drain.is_some());
    let result = (|| {
        let mut store = env.store()?;
        // Observations must be durable before applying a result or delivering it.
        store.conn().pragma_update(None, "synchronous", "FULL")?;
        let queue: Vec<Issue> = match &a.id {
            Some(id) => {
                let issue = store.read(None, |c| {
                    let id = c.resolve_id(id)?;
                    c.issue(&id)
                })?;
                if completed.iter().any(|r| r.issue == issue.id) {
                    return Ok(Ok(Pass::default()));
                }
                let executable_wait = store.read(None, |c| {
                    Ok(c.accepted_wait(&issue.id)?.is_some_and(|wait| {
                        !matches!(wait.payload, trk_core::waits::WaitPayload::Manual)
                    }))
                })?;
                if issue.state != State::Waiting || !executable_wait {
                    return Err(Error::new(
                        Code::InvalidState,
                        format!(
                            "{} is {}{}; there is no named gate to run",
                            issue.id,
                            issue.state,
                            if issue.state == State::Waiting {
                                " on a human"
                            } else {
                                ""
                            }
                        ),
                    )
                    .with_issue(&issue.id));
                }
                vec![issue]
            }
            None => store.read(None, |c| c.check_queue(a.all))?,
        };
        let queue: Vec<_> = queue
            .into_iter()
            .filter(|i| !completed.iter().any(|r| r.issue == i.id))
            .collect();
        let Some(owner) = queue_lock.as_ref() else {
            let mut out = vec![];
            for i in &queue {
                let accepted = store.read(None, |c| dispatch::eligible(c, i))?;
                let Some(accepted) = accepted else { continue };
                let trk_core::waits::WaitPayload::Gated { gate } = &accepted.payload else {
                    continue;
                };
                let request = trk_core::execution::GateRequest::new(&i.id, &accepted)?;
                let limits = &env.user.check;
                let pool_capacity = request
                    .pool
                    .as_ref()
                    .and_then(|p| limits.pools.get(p))
                    .copied();
                let cwd = gate.handler["cwd"].as_str().map(PathBuf::from);
                let problem = cwd.as_ref().filter(|path| !path.is_dir()).map(|path| {
                    format!("the gate's directory {} no longer exists", path.display())
                }).or_else(|| {
                    request.pool.as_ref().filter(|_| pool_capacity.is_none()).map(|pool| {
                        format!("restore [queue.pools] {pool} in TRK_HOME/config.toml for this accepted wait")
                    })
                }).or_else(|| {
                    crate::gates::check_pins(env, i, &accepted, gate, false)
                        .err().map(|e| e.to_string())
                });
                out.push(CheckView {
                    issue: i.id.clone(),
                    title: i.title.clone(),
                    outcome: CheckOutcome::WouldRun(CheckPreview {
                        gate: gate.gate.clone(),
                        locks: request.resources,
                        locks_defaulted: request.locks_defaulted,
                        pool: request.pool,
                        pool_capacity,
                        concurrency: limits.concurrency,
                        reason: i.waiting_reason.clone(),
                        cwd,
                        problem,
                    }),
                });
            }
            return Ok(Ok(Pass {
                results: out,
                gc: collect_gc.then(|| sweep(env, a, None)).flatten(),
            }));
        };
        interrupt.check()?;
        let mut progress = progress;
        let result = dispatch::run(
            owner,
            &mut store,
            queue,
            interrupt,
            executable,
            progress.as_deref_mut(),
        )?;
        let mut pass = match result {
            Ok(pass) => pass,
            Err(holder) => return Ok(Err(holder)),
        };
        interrupt.check()?;
        if collect_gc
            && progress
                .as_ref()
                .map_or(Ok(true), |p| p.watch.enabled(&store))?
        {
            pass.gc = sweep(env, a, progress.as_ref().and_then(|p| p.watch.drain));
        }
        Ok(Ok(pass))
    })();
    if let Some(lock) = queue_lock.as_mut() {
        lock.release()?;
    }
    if !in_server
        && let Ok(Ok(pass)) = &result
        && pass
            .results
            .iter()
            .any(|r| matches!(r.outcome, CheckOutcome::Deferred(_)))
    {
        crate::server::workers::schedule_resume(env);
    }
    result
}

fn run_gate(
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
    i: &Issue,
    accepted: &trk_core::waits::AcceptedWait,
    revision: i64,
) -> Result<CheckView> {
    let env = lock.coordinator.env;
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let trk_core::waits::WaitPayload::Gated { gate: pinned } = &accepted.payload else {
        return Err(Error::new(Code::Internal, "reserved wait has no gate"));
    };
    let previous = accepted.original_claim.as_ref();
    interrupt.check()?;
    let started = Instant::now();
    let gate_record = gate::observe(
        gate::Observation {
            env,
            issue: i,
            accepted,
            pinned,
        },
        &mut store,
        &lock.coordinator.actor,
        lock,
        interrupt,
    )?;
    let run = gate_record.as_ref().map_or_else(
        || CheckRun {
            exit: None,
            timed_out: false,
            output: "Accepted wait changed during execution.".into(),
        },
        |record| gate::telemetry(&record.evidence),
    );
    let gate_detail = gate_record.as_ref().map_or_else(
        || format!("Named gate {}", pinned.gate),
        |record| {
            let evidence = match &record.evidence {
                GateEvidence::Observation { observation } => match observation.outcome {
                    GateOutcome::Pending => "Gate observation: pending",
                    GateOutcome::Satisfied => "Gate observation: satisfied",
                    GateOutcome::NeedsAttention => "Gate observation: needs_attention",
                },
                GateEvidence::RunnerError { .. } => "Runner error",
            };
            format!(
                "Named gate {}; exact durable result {}\n{evidence}",
                pinned.gate, record.result_id
            )
        },
    );
    let duration_ms = match &gate_record {
        Some(record) => record.observation_duration_ms()?,
        None => u64::try_from(started.elapsed().as_millis()).map_err(std::io::Error::other)?,
    };
    let execution = &lock.execution;
    interrupt.check()?;
    let pass_wake = gate_record.as_ref().is_some_and(|record| {
        matches!(&record.evidence, GateEvidence::Observation { observation }
                if observation.outcome == GateOutcome::Satisfied)
    }) && pinned.on_pass == OnPass::Wake;
    let failed = gate_record.as_ref().is_some_and(|record| {
        !matches!(&record.evidence, GateEvidence::Observation { observation }
                if matches!(observation.outcome, GateOutcome::Pending | GateOutcome::Satisfied))
    });
    let mut wake = WakeDisposition {
        status: WakeStatus::NotRequested,
        detail: "This gate result does not request a session wake.".into(),
        next_action: None,
    };
    let session = if failed && i.wake_count >= env.user.check.max_wakes {
        wake = WakeDisposition {
            status: WakeStatus::WakeCapExhausted,
            detail: format!(
                "The failed-gate wake cap of {} is exhausted; no wake was attempted.",
                env.user.check.max_wakes
            ),
            next_action: Some(format!(
                "Inspect `trk show {} --with notes`; a human may run `trk run {}` to start a tracked replacement while it is open.",
                i.id, i.id
            )),
        };
        None
    } else if (pass_wake || failed)
        && let Some(previous) = previous
        && store.read(None, |c| c.worker_route_pending(previous))?
    {
        wake = deferred_wake();
        None
    } else if pass_wake || failed {
        let recorded = store.read(None, |c| c.session_claim(&i.id))?;
        match crate::run::waiting_session(env, &i.id, previous, recorded.as_ref()) {
            Ok(session) => Some(session),
            Err(problem) => {
                wake = problem;
                None
            }
        }
    } else {
        None
    };
    // A terminal probe can outlive a shutdown request. Stop before either
    // restoring authority or handing off to a replacement launcher.
    interrupt.check()?;
    let replacement = if wake.status == WakeStatus::Deferred {
        Some(CheckResult::Deferred)
    } else if wake.status == WakeStatus::LauncherUnavailable
        && let Some(previous) = previous
        && store.read(None, |c| c.worker_policy_unavailable(previous))?
    {
        // The checkout needed to resolve the worker can also own its launcher.
        // Retain the observation instead of declaring the session gone.
        wake = deferred_wake();
        Some(CheckResult::Deferred)
    } else if env.user.check.start_if_gone
        && wake.status == WakeStatus::GoneTerminal
        && let Some(previous) = previous.filter(|claim| claim.run_id.is_some())
        && let Some(record) = &gate_record
    {
        let request = trk_core::ops::GateReplacement {
            execution,
            previous,
            wait_id: &accepted.wait_id,
            revision,
            result_id: &record.result_id,
        };
        let task = if pass_wake {
            "Complete the pending work under the selected workflow and delivery policy. \
                 The issue is not closed and dependents remain blocked."
        } else {
            "Repair the reported observation or runner error within the selected workflow's \
                 authority, then submit the named gate again, or release if you cannot repair it."
        };
        let message = format!(
            "The waiting queue is replacing the confirmed-gone session for {}.\n\
                 {task}\n\nPending work: {}\n\n{gate_detail}\n\nSummary/diagnostic:\n{}",
            i.id,
            accepted.pending_work,
            run.output.trim_end(),
        );
        // Observation validated the receipt. Only this completion, not a timer
        // or repair wake, may re-open a delivered target for a replacement.
        let delivered = (pass_wake && pinned.purpose == trk_core::waits::GatePurpose::Completion)
            .then(|| Delivery {
                context: &pinned.context,
                // Only a required attestation was matched to the receipt. Other
                // broker output and display facts cannot authorize a new HEAD.
                publication: accepted.obligations["receipt"]["attestations"]
                    .as_array()
                    .is_some_and(|required| required.iter().any(|cap| cap == "branch:land"))
                    .then_some(&record.attestations["branch:land"]["evidence"]),
            });
        let (result, disposition) =
            launch_gate_replacement(env, &store, &request, &message, pass_wake, delivered);
        wake = disposition;
        Some(result)
    } else {
        None
    };
    finish_gate(
        lock,
        &mut store,
        i,
        accepted,
        GateResolution {
            revision,
            record: gate_record.as_ref(),
            run: &run,
            duration_ms,
            gate_detail: &gate_detail,
            failed,
            session: session.as_ref(),
            replacement,
            wake,
        },
    )
}

struct GateResolution<'a> {
    revision: i64,
    record: Option<&'a trk_core::waits::GateResultRecord>,
    run: &'a CheckRun,
    duration_ms: u64,
    gate_detail: &'a str,
    failed: bool,
    session: Option<&'a crate::run::WaitingSession>,
    replacement: Option<CheckResult>,
    wake: WakeDisposition,
}

fn finish_gate(
    lock: &mut Lock<'_>,
    store: &mut trk_core::Store,
    i: &Issue,
    accepted: &trk_core::waits::AcceptedWait,
    resolution: GateResolution<'_>,
) -> Result<CheckView> {
    let GateResolution {
        revision,
        record: gate_record,
        run,
        duration_ms,
        gate_detail,
        failed,
        session,
        replacement,
        mut wake,
    } = resolution;
    let env = lock.coordinator.env;
    let actor = &lock.coordinator.actor;
    let execution = &lock.execution;
    let previous = accepted.original_claim.as_ref();
    let journal_actor = if replacement.is_some() {
        trk_core::wake::QUEUE_WAKE_ACTOR
    } else {
        actor
    };
    let (mut result, mut recorded_revision) = store.write(journal_actor, false, |c| {
        let current_revision = c.issue_revision(&i.id)?;
        execution.verify(c)?;
        if replacement.is_none() && !execution.current(c)? {
            return Ok((CheckResult::Skipped, current_revision));
        }
        let result = match (replacement, gate_record) {
            (Some(CheckResult::Deferred), Some(record)) if execution.current(c)? => {
                c.defer_gate_replacement(&i.id, &record.result_id)?;
                CheckResult::Deferred
            }
            (Some(result), Some(record)) => {
                if c.record_gate_replacement(&record.result_id, result, &wake.detail)? {
                    result
                } else if current_revision == revision {
                    c.restore_gate_result(&i.id, &record.result_id, None)?
                } else {
                    CheckResult::Skipped
                }
            }
            (None, Some(record)) => {
                c.restore_gate_result(&i.id, &record.result_id, session.map(|s| s.claim))?
            }
            (_, None) => CheckResult::Skipped,
        };
        match result {
            CheckResult::PassWoken { claim } | CheckResult::Woken { claim } => {
                execution.phase(c, "delivering", Some(claim))?;
            }
            CheckResult::Passed if previous.is_some() => execution.phase(c, "delivering", None)?,
            _ => execution.phase(c, "finished", None)?,
        }
        Ok((result, c.issue_revision(&i.id)?))
    })?;
    if let CheckResult::PassWoken { claim } | CheckResult::Woken { claim } = result {
        let passed = matches!(result, CheckResult::PassWoken { .. });
        let (source, message) = if passed {
            (
                "gate-pass-wake",
                format!(
                    "The named gate passed for {}. Your claim has been restored with a fresh lease. \
                     Complete the pending work under the selected workflow and delivery policy. \
                     The issue is not closed and dependents remain blocked. Another successful \
                     pass-wake requires explicit one-shot human authorization.\n\nPending work: {}\n\n{gate_detail}",
                    i.id, accepted.pending_work,
                ),
            )
        } else {
            let wake_count = store.read(None, |c| Ok(c.issue(&i.id)?.wake_count))?;
            (
                "gate-wake",
                format!(
                    "The named gate requires repair for {} (wake {wake_count} of {}). Your claim has been restored. \
                     Repair the reported observation or runner error within the selected workflow's authority, then submit \
                     the named gate again, or release if this session cannot repair it.\n\n{gate_detail}\n\nSummary/diagnostic:\n{}",
                    i.id,
                    env.user.check.max_wakes,
                    run.output.trim_end(),
                ),
            )
        };
        if let Err(problem) = deliver_wake(store, execution, claim, session, env, source, &message)
        {
            wake = problem;
            let reopened = store.write(actor, false, |c| {
                execution.phase(c, "finished", Some(claim))?;
                let reopened = c.check_wake_failed(&i.id, claim)?;
                recorded_revision = c.issue_revision(&i.id)?;
                Ok(reopened)
            })?;
            result = match (reopened, passed) {
                (false, _) => CheckResult::Skipped,
                (true, true) => CheckResult::PassReopened,
                (true, false) => CheckResult::Failed,
            };
        } else {
            wake = delivered_wake();
            store.write(actor, false, |c| {
                execution.phase(c, "finished", Some(claim))?;
                c.record_wait_delivery(
                    &i.id,
                    claim,
                    "delivered",
                    "Wake delivered to the original waiting session.",
                )?;
                Ok(())
            })?;
        }
    } else if result == CheckResult::Passed {
        // Passing UI updates remain advisory, including the Herdr marker.
        let message = format!(
            "Informational update: the named gate passed for {}. The issue is closed; no further action is required.",
            i.id
        );
        if let Some(claim) = previous
            && !store.read(None, |c| c.worker_route_pending(claim))?
        {
            store.read(None, |c| execution.verify(c))?;
            let _ = crate::run::notify_waiting_session(env, execution, claim, &message);
        }
    }
    if result == CheckResult::Deferred {
        wake = deferred_wake();
    }
    if result == CheckResult::Skipped {
        wake = WakeDisposition {
            status: WakeStatus::Stale,
            detail: format!(
                "{} changed while observing its gate or delivering; newer state was left untouched. {}",
                i.id, wake.detail
            ),
            next_action: Some(format!(
                "Inspect `trk show {}` before further action.",
                i.id
            )),
        };
    }
    store.write(journal_actor, false, |c| {
        execution.phase(c, "finished", None)?;
        if !matches!(
            result,
            CheckResult::Replaced | CheckResult::PassReplaced | CheckResult::ReplacementFailed
        ) && c.issue_revision(&i.id)? != recorded_revision
        {
            wake.status = WakeStatus::Stale;
            wake.detail
                .push_str(" Newer lifecycle state was left untouched.");
            wake.next_action = Some(format!(
                "Inspect `trk show {}` before further action.",
                i.id
            ));
        }
        c.check_run_record(&i.id, result, run, duration_ms, Some(&wake))?;
        execution.release(c)?;
        lock.coordinator.admitted(c)
    })?;
    // The journal transaction released the execution; cleanup must not retry it.
    lock.release_attempted = true;
    let now = store.read(None, |c| c.issue(&i.id))?;
    Ok(CheckView {
        issue: i.id.clone(),
        title: i.title.clone(),
        outcome: CheckOutcome::recorded(
            result,
            CheckExecution {
                exit: run.exit,
                timed_out: run.timed_out,
                duration_ms,
                state: now.state,
                next_check_at: now.next_check_at,
                output: failed.then(|| run.output.trim_end().to_owned()),
                wake: Some(wake),
            },
        ),
    })
}

#[derive(Clone, Copy)]
pub(crate) struct Delivery<'a> {
    pub(crate) context: &'a Value,
    publication: Option<&'a Value>,
}

impl<'a> Delivery<'a> {
    /// Read-only completions can observe a different upstream revision, but
    /// only an attested local publication can change the adopted checkout.
    pub(crate) fn checkout_head(self) -> Option<&'a str> {
        let accepted = self.context["head_oid"].as_str()?;
        let Some(proof) = self.publication else {
            return Some(accepted);
        };
        let published = proof["published_oid"].as_str()?;
        (proof["accepted_oid"] == accepted && proof["verified_oid"] == published)
            .then_some(published)
    }
}

fn launch_gate_replacement(
    env: &Env,
    store: &trk_core::Store,
    request: &trk_core::ops::GateReplacement<'_>,
    message: &str,
    passed: bool,
    delivered: Option<Delivery<'_>>,
) -> (CheckResult, WakeDisposition) {
    let id = &request.previous.issue_id;
    match crate::run::replace_gate_session(env, store, request, message, delivered) {
        Ok(launch) => {
            let briefing_missing = launch["briefing_delivery"] == "not_delivered";
            let (Some(run), Some(terminal)) =
                (launch["run_id"].as_str(), launch["terminal"].as_str())
            else {
                return (
                    if passed { CheckResult::PassReplaced } else { CheckResult::Replaced },
                    WakeDisposition {
                        status: WakeStatus::ReplacementStarted,
                        detail: "Queue started a replacement but its run or terminal identity was missing.".into(),
                        next_action: Some(format!("Inspect `trk show {id} --with notes,runs,claims`; do not start another run.")),
                    },
                );
            };
            let detail = if briefing_missing {
                format!(
                    "Queue started replacement run {run} in {terminal}, but the briefing was not delivered."
                )
            } else {
                format!("Queue started replacement run {run} in {terminal}.")
            };
            (
                if passed { CheckResult::PassReplaced } else { CheckResult::Replaced },
                WakeDisposition {
                    status: WakeStatus::ReplacementStarted,
                    detail,
                    next_action: briefing_missing.then(|| format!(
                        "Inspect `trk show {id} --with notes,runs,claims` and deliver the retained briefing to the replacement; do not start another run."
                    )),
                },
            )
        }
        Err(Error::Coded(error)) if error.detail.get("worker_full") == Some(&Value::Bool(true)) => {
            (CheckResult::Deferred, deferred_wake())
        }
        Err(error) => (
            CheckResult::ReplacementFailed,
            WakeDisposition {
                status: WakeStatus::ReplacementFailed,
                detail: format!(
                    "Queue replacement did not confirm a start: {}",
                    error.message()
                ),
                next_action: Some(format!(
                    "Inspect `trk show {id} --with notes,runs,claims`. {}",
                    error.hint().unwrap_or(
                        "Resolve any pending or uncertain launch before starting work again."
                    ),
                )),
            },
        ),
    }
}

fn deferred_wake() -> WakeDisposition {
    WakeDisposition {
        status: WakeStatus::Deferred,
        detail: "Gate result saved; continuation queued for worker capacity. No claim restored."
            .into(),
        next_action: None,
    }
}

fn delivered_wake() -> WakeDisposition {
    WakeDisposition {
        status: WakeStatus::Delivered,
        detail: "Wake delivered to the original waiting session.".into(),
        next_action: None,
    }
}

fn deliver_wake(
    store: &trk_core::Store,
    execution: &Execution,
    claim: i64,
    session: Option<&crate::run::WaitingSession>,
    env: &Env,
    source: &str,
    message: &str,
) -> std::result::Result<(), WakeDisposition> {
    let issue = &execution.issue_id;
    let unchanged = store.read(None, |c| {
        execution.verify(c)?;
        Ok(c.issue(issue)?.state == State::Claimed
            && c.active_claim(issue)?
                .is_some_and(|active| active.id == claim))
    });
    if !matches!(unchanged, Ok(true)) {
        return Err(WakeDisposition {
            status: WakeStatus::Stale,
            detail: "The restored claim changed before delivery; no wake was sent.".into(),
            next_action: Some(format!("Inspect `trk show {issue}` before further action.")),
        });
    }
    session
        .ok_or_else(|| WakeDisposition {
            status: WakeStatus::Stale,
            detail: "No waiting session was selected for the restored claim; no wake was sent."
                .into(),
            next_action: Some(format!("Inspect `trk show {issue}` before further action.")),
        })?
        .deliver(env, execution, source, message)
}

fn line(v: &CheckView, r: &Renderer) -> String {
    let id = r.issue_id(&v.issue);
    let title = &v.title;
    let mut text = match &v.outcome {
        CheckOutcome::Passed(_) => format!(
            "{} {id}  {}  {title}",
            r.ready("✓"),
            r.ready("passed → closed")
        ),
        CheckOutcome::PassWoken(_) => format!(
            "{} {id}  {}  {title}",
            r.ready("✓"),
            r.ready("passed → claimed, session woken for post-pass work")
        ),
        CheckOutcome::PassReplaced(_) => format!(
            "{} {id}  {}  {title}",
            r.ready("✓"),
            r.ready("passed → replacement started for post-pass work")
        ),
        CheckOutcome::PassReopened(_) => format!(
            "{} {id}  {}  {title}",
            r.warning("!"),
            r.warning("passed → open, post-pass work pending")
        ),
        CheckOutcome::Deferred(_) => format!(
            "{} {id}  {}  {title}",
            r.activity("◷"),
            r.activity("wake queued for worker capacity")
        ),
        CheckOutcome::Retry(run) => format!(
            "{} {id}  {}  {title}",
            r.activity("◷"),
            r.activity(&format!(
                "pending → waiting, next {}",
                run.next_check_at.as_deref().map(until).unwrap_or_default()
            ))
        ),
        CheckOutcome::Failed(run) | CheckOutcome::Woken(run) | CheckOutcome::Replaced(run) => {
            format!(
                "{} {id}  {} → {}, output in a note  {title}",
                r.failure("✗"),
                r.failure(&if run.timed_out {
                    "runner error (timed out)".to_string()
                } else {
                    // Compatibility exits distinguish observation telemetry from
                    // runner errors, not handler process status.
                    match run.exit {
                        Some(_) => "needs_attention".to_string(),
                        None => "runner error".to_string(),
                    }
                }),
                match &v.outcome {
                    CheckOutcome::Woken(_) => "claimed, session woken",
                    CheckOutcome::Replaced(_) => "replacement started for repair",
                    _ => "open",
                }
            )
        }
        CheckOutcome::ReplacementFailed(_) => format!(
            "{} {id}  {}  {title}",
            r.warning("!"),
            r.warning("replacement launch not confirmed")
        ),
        CheckOutcome::Skipped(_) => format!(
            "{} {id}  {}  {title}",
            r.warning("-"),
            r.warning("changed while observing its gate or delivering its wake")
        ),
        CheckOutcome::WouldRun(preview) => {
            let mut s = format!(
                "{id}  {title}\n    {}  {}",
                r.activity("gate"),
                preview.gate,
            );
            let _ = write!(
                s,
                "\n    locks: {}{}; queue limit: {}",
                preview
                    .locks
                    .iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", "),
                if preview.locks_defaulted {
                    " (global default)"
                } else {
                    ""
                },
                preview.concurrency
            );
            if let Some(pool) = &preview.pool {
                let _ = write!(s, "; pool: {pool}");
                if let Some(limit) = preview.pool_capacity {
                    let _ = write!(s, " (limit {limit})");
                }
            }
            if let Some(c) = &preview.cwd {
                let _ = write!(s, "\n    {}     {}", r.activity("in"), c.display());
            }
            if let Some(p) = &preview.problem {
                let _ = write!(s, "\n    {} {p}", r.failure("✗"));
            }
            s
        }
    };
    if let CheckOutcome::Failed(run)
    | CheckOutcome::PassReopened(run)
    | CheckOutcome::Replaced(run)
    | CheckOutcome::PassReplaced(run)
    | CheckOutcome::ReplacementFailed(run) = &v.outcome
        && let Some(wake) = &run.wake
    {
        let _ = write!(text, "\n    {}", wake.detail);
        if let Some(action) = &wake.next_action {
            let _ = write!(text, "\n    {action}");
        }
    }
    text
}

fn busy_text(h: &Value) -> String {
    if h["resuming"] == true {
        return "waiting queue is busy restoring a session; nothing done".into();
    }
    if h["pid"].as_i64() == Some(i64::from(std::process::id()))
        && hostname().is_some_and(|host| h["host"].as_str() == Some(host))
    {
        return format!(
            "waiting queue ownership is retained by this runner (pid {}, pgid {}); its gate process group may still be running. Stop this runner and inspect the group before recovery",
            h["pid"], h["pgid"],
        );
    }
    format!(
        "waiting queue is busy (pid {}{}, since {}); nothing done. For a stale holder, ask a human to inspect it and run `trk queue unlock`",
        h["pid"],
        h["host"]
            .as_str()
            .map(|x| format!(" on {x}"))
            .unwrap_or_default(),
        h["started_at"].as_str().unwrap_or("?")
    )
}

pub(crate) fn unlock(env: &Env) -> Result<Out> {
    let actor = env.actor()?;
    if ActorId::parse(actor)?.is_agent() {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may unlock the waiting queue",
        )
        .with_hint("ask the human to inspect the holder and run `trk queue unlock`"));
    }
    let mut store = env.store()?;
    let (holder, executions) = store.read(None, |c| Ok((c.check_lock()?, c.executions()?)))?;
    for execution in &executions {
        if execution.phase != "reconcile" && !stopped(execution) {
            return Err(Error::new(
                Code::InvalidState,
                "queue execution may still be running; unlock refused",
            )
            .with_detail("holder", json!(execution)));
        }
    }
    if let Some((pid, host, started, pgid)) = &holder
        && hostname().is_some_and(|here| host.as_deref() == Some(here))
        && (holder_alive(*pid, started) || pgid.is_some_and(group_alive))
    {
        return Err(Error::new(
            Code::InvalidState,
            "waiting queue holder may still be running; unlock refused",
        )
        .with_detail(
            "holder",
            json!({
                "pid": pid, "host": host, "started_at": started, "pgid": pgid,
            }),
        )
        .with_hint("stop the runner and its gate process group before unlocking"));
    }
    let unlocked = store.write(actor, false, |c| {
        if c.executions()? != executions {
            return Err(Error::new(
                Code::InvalidState,
                "queue executions changed; inspect again",
            ));
        }
        let mut changed = c.check_lock_unlock(holder.as_ref())?;
        for execution in &executions {
            if execution.phase != "reconcile" {
                c.recover_execution(execution, true)?;
                changed = true;
            }
        }
        Ok(changed)
    })?;
    let holder = holder.map(|(pid, host, started, pgid)| {
        json!({
            "pid": pid, "host": host, "started_at": started, "pgid": pgid,
        })
    });
    let text = match &holder {
        Some(h) => format!(
            "unlocked waiting queue (pid {}, host {}, since {}, pgid {})",
            h["pid"], h["host"], h["started_at"], h["pgid"],
        ),
        None if unlocked => {
            "recovered interrupted queue execution; inspect the issue before continuing".to_string()
        }
        None => "waiting queue is not locked; nothing done".to_string(),
    };
    Ok(Out::Text(
        text,
        json!({"unlocked": unlocked, "holder": holder, "executions": executions}),
    ))
}

/// Read-only queue inspection, including human waits and independent lock status.
pub(crate) fn list(env: &Env) -> Result<Out> {
    let store = env.store()?;
    let (issues, queue, lock, executions) = store.read(env.actor.as_deref(), |c| {
        Ok((
            c.list("state=waiting", Some("next-run"), None)?,
            c.queue()?,
            c.check_lock()?,
            c.executions()?,
        ))
    })?;
    let lock = lock.map(|(pid, host, started, pgid)| {
        json!({"pid": pid, "host": host, "started_at": started, "pgid": pgid})
    });
    let mut text = match &queue.runner {
        Some(runner) => format!(
            "queue: runner {} on {} ({})",
            runner.pid,
            runner.host.as_deref().unwrap_or("?"),
            if runner.busy { "busy" } else { "idle" },
        ),
        None => "queue: runner not watching".to_owned(),
    };
    if let Some(lock) = &lock {
        let _ = writeln!(
            text,
            "; locked by pid {} on {} since {} (pgid {})",
            lock["pid"], lock["host"], lock["started_at"], lock["pgid"],
        );
    } else {
        text.push_str("; unlocked\n");
    }
    for e in &executions {
        let _ = writeln!(
            text,
            "{}  {:?} {} generation {} on {} pid {} pgid {:?} since {}: {:?}",
            e.issue_id,
            e.owner.kind,
            e.phase,
            e.generation,
            e.owner.host,
            e.owner.pid,
            e.pgid,
            e.owner.started_at,
            e.owner.resources
        );
    }
    if issues.is_empty() {
        text.push_str("no waiting issues");
    } else {
        let mut table = comfy_table::Table::new();
        table.load_style(comfy_table::presets::NOTHING);
        table.set_header(["ISSUE", "WAIT", "REASON", "NEXT RUN", "LAST CHECK", "QUEUE"]);
        for issue in &issues {
            let waiting = issue.waiting.as_ref().ok_or_else(|| {
                Error::new(Code::InvalidState, "waiting issue has no waiting details")
                    .with_issue(&issue.id)
            })?;
            let mut state = waiting
                .resumption
                .as_ref()
                .map_or_else(String::new, |kind| {
                    format!("{kind} continuation queued for worker capacity")
                });
            if let Some(phase) = waiting.phase {
                state.push_str(phase.as_str());
            } else if state.is_empty()
                && matches!(waiting.accepted.as_ref().map(|wait| &wait.payload),
                    Some(trk_core::waits::WaitPayload::Gated { gate }) if gate.observes_blockers())
            {
                state.push_str("waiting for blocker changes");
            }
            if let Some(admission) = &waiting.admission {
                schedule::admission_state(&mut state, admission);
            }
            table.add_row([
                issue.id.as_str(),
                match waiting.accepted.as_ref().map(|wait| &wait.payload) {
                    Some(trk_core::waits::WaitPayload::Gated { gate }) => gate.gate.as_str(),
                    _ => "(human decision)",
                },
                waiting.reason.as_deref().unwrap_or(""),
                waiting.next_check_at.as_deref().unwrap_or(""),
                waiting.last_check_at.as_deref().unwrap_or(""),
                &state,
            ]);
        }
        text.push_str(&table.to_string());
    }
    Ok(Out::Text(
        text,
        json!({"issues": issues, "queue_runner": queue.runner, "queue": queue, "lock": lock, "executions": executions}),
    ))
}

pub(crate) fn check(
    env: &Env,
    a: CheckArgs,
    mut completed: Vec<CheckView>,
    renderer: &Renderer,
) -> Result<Out> {
    let executable = Executable::new()?;
    let interrupt = Interrupt::new()?;
    if a.watch.is_some() {
        return watch_loop(
            env,
            a,
            completed,
            renderer,
            WatchRuntime {
                interrupt: &interrupt,
                executable: Some(&executable),
                drain: None,
                output: &mut std::io::stdout(),
                diagnostics: &mut std::io::stderr(),
            },
        );
    }
    let mut seen_skips = HashSet::new();
    if executable.changed()? {
        executable.restart(env, &completed, false)?;
    }
    match pass(
        env,
        &a,
        &interrupt,
        Some(&executable),
        &completed,
        true,
        None,
    )? {
        Err(holder) => {
            let mut text = completed
                .iter()
                .map(|v| line(v, renderer))
                .collect::<Vec<_>>();
            text.push(renderer.warning(&busy_text(&holder)));
            Ok(Out::Text(
                text.join("\n"),
                json!({"busy": true, "holder": holder, "results": completed}),
            ))
        }
        Ok(pass) => {
            completed.extend(pass.results);
            if executable.changed()? {
                executable.restart(env, &completed, false)?;
            }
            let results = completed;
            let mut text = if results.is_empty() {
                if a.all || a.id.is_some() {
                    renderer.activity("no waiting issue has a named gate")
                } else {
                    renderer.activity("no gate is due")
                }
            } else {
                results
                    .iter()
                    .map(|v| line(v, renderer))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let gc_text = gc_lines(pass.gc.as_ref(), &mut seen_skips, renderer);
            if !gc_text.is_empty() {
                text.push('\n');
                text.push_str(&gc_text.join("\n"));
            }
            let mut data = json!({"busy": false, "results": results});
            if let Some(gc) = pass.gc {
                data["gc"] = gc;
            }
            Ok(Out::Text(text, data))
        }
    }
}

struct WatchRuntime<'a> {
    interrupt: &'a Interrupt,
    executable: Option<&'a Executable>,
    drain: Option<&'a crate::server::drain::Drain>,
    output: &'a mut dyn Write,
    diagnostics: &'a mut dyn Write,
}

fn watch_loop(
    env: &Env,
    mut a: CheckArgs,
    mut completed: Vec<CheckView>,
    renderer: &Renderer,
    runtime: WatchRuntime<'_>,
) -> Result<Out> {
    let WatchRuntime {
        interrupt,
        executable,
        drain,
        output,
        diagnostics,
    } = runtime;
    let mut seen_skips = HashSet::new();
    let pause = a.watch.take().flatten();
    let seconds = parse_duration(pause.as_deref().unwrap_or(WATCH_PAUSE))?
        .as_secs()
        .max(1);
    let pause = Duration::from_secs(seconds.unsigned_abs());
    let watch = watch::Watch::register(env, seconds, drain)?;
    // Keep one read connection for cheap deadline/ownership polls.
    let store = env.store()?;
    let mut next_gc = Instant::now();
    // Runs until interrupted; each result is printed as it happens.
    loop {
        if !watch.enabled(&store)? {
            return Ok(Out::Silent(json!({"disabled": true})));
        }
        lifecycle::bound_log(&env.loc.home.dir)?;
        interrupt.check()?;
        if let Some(executable) = executable
            && executable.changed()?
        {
            executable.restart(env, &completed, watch.managed())?;
        }
        let collect_gc = Instant::now() >= next_gc;
        let mut busy = false;
        let mut failed = false;
        watch.pass(false)?;
        let mut progress = dispatch::Progress {
            watch: &watch,
            output,
            renderer,
            continuous: a.id.is_none() && !a.all && !a.dry_run,
        };
        match pass(
            env,
            &a,
            interrupt,
            executable,
            &completed,
            collect_gc,
            Some(&mut progress),
        ) {
            Ok(Ok(pass)) => {
                if collect_gc {
                    next_gc = Instant::now() + pause;
                }
                if a.dry_run {
                    for r in &pass.results {
                        writeln!(output, "{}", line(r, renderer))?;
                    }
                }
                for line in gc_lines(pass.gc.as_ref(), &mut seen_skips, renderer) {
                    writeln!(output, "{line}")?;
                }
                completed.extend(pass.results);
            }
            Ok(Err(holder)) => {
                busy = true;
                if holder["resuming"] != true
                    && holder["pid"].as_i64() == Some(i64::from(std::process::id()))
                    && hostname().is_some_and(|host| holder["host"].as_str() == Some(host))
                {
                    return Err(Error::new(Code::InvalidState, busy_text(&holder)));
                }
                writeln!(diagnostics, "{}", renderer.warning(&busy_text(&holder)))?;
            }
            Err(e) => {
                // Fatal ownership cleanup must reach the outer runner recorder
                // unchanged. A contended recording here would mask it and add
                // another busy timeout before shutdown.
                if matches!(&e, Error::Coded(error) if error.detail.get("queue_lock_release_failed") == Some(&Value::Bool(true)))
                {
                    return Err(e);
                }
                if interrupt.check().is_ok() && watch.enabled(&store)? {
                    lifecycle::failure(env, &e.message())?;
                }
                failed = true;
                writeln!(
                    diagnostics,
                    "{} {}",
                    renderer.failure("error:"),
                    e.message()
                )?;
            }
        }
        watch.pass(true)?;
        lifecycle::bound_log(&env.loc.home.dir)?;
        if !watch.enabled(&store)? {
            return Ok(Out::Silent(json!({"disabled": true})));
        }
        // Forced/preview passes must not replay unchanged work at every poll.
        // Busy holders are polled without repeatedly taking/probing the lock;
        // the maximum idle interval still retries stale-holder recovery.
        let due_driven = a.id.is_none() && !a.all && !a.dry_run && !failed;
        let mut until = Instant::now() + pause;
        if !busy && !failed {
            until = until.min(next_gc);
        }
        // A direct send can own a resource without owning check_lock.
        // Don't spin through write transactions while that fence is live.
        let mut control_poll = if busy {
            Instant::now() + Duration::from_millis(250)
        } else {
            Instant::now()
        };
        let mut due_at = until;
        // A new or replaced wait can move the next deadline from hours
        // away to now. Probe for commits cheaply between control polls,
        // without scanning the queue or taking ownership on every tick.
        let observe_commits = due_driven && !busy;
        let mut version = None;
        if due_driven {
            watch.next_pass(until)?;
        }
        loop {
            let now = Instant::now();
            if now >= until {
                break;
            }
            interrupt.check()?;
            if observe_commits {
                // Sample before reading deadlines: a concurrent commit must
                // either appear in that read or invalidate it on the next tick.
                let current = store
                    .conn()
                    .prepare_cached("PRAGMA data_version")?
                    .query_row([], |row| row.get::<_, i64>(0))?;
                if version.replace(current) != Some(current) {
                    control_poll = now;
                }
            }
            if now >= control_poll {
                if !watch.enabled(&store)? {
                    return Ok(Out::Silent(json!({"disabled": true})));
                }
                lifecycle::bound_log(&env.loc.home.dir)?;
                if let Some(executable) = executable
                    && executable.changed()?
                {
                    executable.restart(env, &completed, watch.managed())?;
                }
                if due_driven {
                    let delay = store.read(None, |c| {
                        if busy && c.check_lock()?.is_some() {
                            return Ok(None);
                        }
                        c.check_delay()
                    })?;
                    let next = delay.map_or(until, |delay| now + delay).min(until);
                    // Starting a pass clears next_pass_at. Don't open a new
                    // connection and commit a superseded timestamp first.
                    if next <= Instant::now() {
                        break;
                    }
                    if next.duration_since(due_at).max(due_at.duration_since(next))
                        > Duration::from_millis(50)
                    {
                        watch.next_pass(next)?;
                    }
                    due_at = next;
                }
                control_poll = now + Duration::from_millis(250);
            }
            if now >= due_at {
                break;
            }
            let wake = due_at.min(until).min(control_poll);
            let wake = if observe_commits {
                wake.min(now + Duration::from_millis(50))
            } else {
                wake
            };
            std::thread::sleep(wake.saturating_duration_since(Instant::now()));
        }
        completed.clear();
    }
}
