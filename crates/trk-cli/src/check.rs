//! `trk queue run`: run waiting conditions, one at a time.
//!
//! A condition is a shell command an agent left behind. Exit 0 closes the issue
//! or wakes its session for post-pass work, 75 means retry, and anything
//! else wakes its live session or returns it to open with the output as a note.
//! Only one queue runner runs at a time, so conditions that merge never race.

mod gate;
pub(crate) mod lifecycle;
mod restart;
mod schedule;
pub(crate) mod supervisor;
mod view;
mod watch;

pub(crate) use schedule::schedule;
pub(crate) use view::CheckView;
use view::{CheckExecution, CheckOutcome, CheckPreview};

use restart::Executable;
pub(crate) use restart::resume;

use std::collections::{HashSet, VecDeque};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_core::config::parse_duration;
use trk_core::error::{Code, Error, Result};
use trk_core::model::{ActorId, CHECK_RETRY_EXIT, Issue, OnPass, State};
use trk_core::ops::{CHECK_OUTPUT_TAIL, CheckResult, CheckRun};
use trk_core::system::{Liveness, group_liveness, hostname, process_liveness};
use trk_core::wake::{WakeDisposition, WakeStatus};

use crate::env::{Env, git};
use crate::render::{Out, Renderer, until};

pub struct CheckArgs {
    pub id: Option<String>,
    pub all: bool,
    /// `Some(None)`: watch with the default maximum idle/GC interval.
    pub watch: Option<Option<String>>,
    pub dry_run: bool,
    pub no_gc: bool,
}

const WATCH_PAUSE: &str = "30s";

/// Owns both the queue lock and its current process group. Never release the
/// durable ownership record until all live members of the group have stopped.
struct Lock<'a> {
    env: &'a Env,
    actor: String,
    pid: i64,
    child: Option<Child>,
    release_attempted: bool,
}

impl Lock<'_> {
    fn start(&mut self, cmd: &mut Command) -> std::io::Result<()> {
        self.start_checked(cmd, None)
    }

    fn start_checked(
        &mut self,
        cmd: &mut Command,
        expected: Option<(&str, &str, i64)>,
    ) -> std::io::Result<()> {
        self.child = Some(cmd.spawn()?);
        let child = self.child.as_mut().unwrap();
        let pgid = i64::from(child.id());
        // The shell waits on stdin. A crash before this commit closes the pipe
        // without authorizing any check side effects; afterwards recovery sees
        // the group even if this runner is killed before writing the token.
        self.env
            .store()
            .and_then(|mut s| {
                s.write(&self.actor, false, |c| {
                    if let Some((issue, wait_id, revision)) = expected
                        && (c.issue_revision(issue)? != revision
                            || c.accepted_wait(issue)?
                                .is_none_or(|wait| wait.wait_id != wait_id))
                    {
                        return Err(Error::new(
                            Code::InvalidState,
                            "accepted gate changed before execution authorization",
                        ));
                    }
                    c.check_lock_group(self.pid, Some(pgid))
                })
            })
            .map_err(std::io::Error::other)?;
        child.stdin.take().unwrap().write_all(b"run\n")
    }

    fn finish(&mut self) -> std::io::Result<()> {
        let Some(child) = self.child.as_mut() else {
            return Ok(());
        };
        let pgid = child.id();
        kill_group(pgid, libc::SIGTERM);
        let grace = Instant::now();
        loop {
            child.try_wait()?;
            if !group_alive(i64::from(pgid)) {
                break;
            }
            if grace.elapsed() >= Duration::from_secs(2) {
                kill_group(pgid, libc::SIGKILL);
            }
            // If cleanup cannot establish safety, leave the durable lock for
            // recovery instead of ever starting another check.
            if grace.elapsed() >= Duration::from_secs(5) {
                return Err(std::io::Error::other(
                    "condition process group did not stop",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        child.wait()?;
        self.env
            .store()
            .and_then(|mut s| s.write(&self.actor, false, |c| c.check_lock_group(self.pid, None)))
            .map_err(std::io::Error::other)?;
        self.child = None;
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        self.release_attempted = true;
        let mut backoff = Duration::from_millis(100);
        for attempt in 0..3 {
            let result = (|| {
                self.finish()?;
                self.env.store()?.write(&self.actor, false, |c| {
                    c.check_lock_current(self.pid, hostname(), None, 0)?;
                    c.check_lock_release(self.pid)
                })
            })();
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
                        "stop the runner; ownership is retained until its condition group is gone",
                    ));
                }
            }
        }
        unreachable!()
    }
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

/// Take the lock only when the previous runner and its group are gone, or this
/// serial runner owns an abandoned row with no surviving group.
/// Unknown hosts or liveness failures conservatively retain ownership.
fn lock<'a>(env: &'a Env, actor: &str) -> Result<std::result::Result<Lock<'a>, Value>> {
    let pid = i64::from(std::process::id());
    let host = hostname();
    let mut store = env.store()?;
    loop {
        let previous = store.read(None, |c| c.check_lock())?;
        // Liveness probes may run ps. Never hold the SQLite writer while
        // waiting for an external command, even during stale-lock recovery.
        if let Some((p, h, started, pgid)) = &previous {
            let here = host.is_some() && h.as_deref() == host;
            if !here || (*p != pid && holder_alive(*p, started)) || pgid.is_some_and(group_alive) {
                return Ok(Err(json!({
                    "pid": p, "host": h, "started_at": started, "pgid": pgid,
                })));
            }
        }
        let taken = store.write(actor, false, |c| {
            if c.check_lock()? != previous {
                return Ok(false);
            }
            c.check_lock_take(pid, host)?;
            Ok(true)
        })?;
        if taken {
            return Ok(Ok(Lock {
                env,
                actor: actor.to_string(),
                pid,
                child: None,
                release_attempted: false,
            }));
        }
    }
}

/// Human resume serializes claim restoration and delivery with condition subprocesses.
pub(crate) fn with_queue_lock<T>(env: &Env, f: impl FnOnce() -> Result<T>) -> Result<T> {
    let actor = env.actor()?.to_string();
    let mut lock = lock(env, &actor)?.map_err(|holder| {
        Error::new(Code::InvalidState, "waiting queue is busy; resume refused")
            .with_detail("holder", holder)
            .with_hint("wait for the in-flight condition and retry `trk resume`; for a stale holder, ask a human to inspect it and run `trk queue unlock`")
    })?;
    let result = f();
    lock.release()?;
    result
}

/// Serialize GC with conditions, not with unrelated database writers. Previews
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
            .with_hint("wait for the in-flight condition and retry `trk gc`; for a stale holder, ask a human to inspect it and run `trk queue unlock`")
    };
    if dry_run {
        let host = hostname();
        let previous = env.store()?.read(None, |c| c.check_lock())?;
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
    let mut lock = lock(env, &actor)?.map_err(busy)?;
    let result = f();
    lock.release()?;
    result
}

/// Where a condition runs and what it sees.
struct Place {
    cwd: PathBuf,
    repo: Option<PathBuf>,
    branch: String,
}

fn place(env: &Env, issue: &Issue) -> std::result::Result<Place, String> {
    let repo = env.checkout();
    let cwd = match &issue.wait_cwd {
        Some(w) if Path::new(w).is_dir() => PathBuf::from(w),
        Some(w) => {
            return Err(format!(
                "the condition's directory {w} no longer exists, so the condition cannot run"
            ));
        }
        None => match &repo {
            Some(r) => r.clone(),
            None => env.root.clone(),
        },
    };
    let branch = git(&cwd, &["branch", "--show-current"])
        .filter(|b| !b.is_empty())
        .unwrap_or_else(|| issue.id.clone());
    Ok(Place { cwd, repo, branch })
}

fn kill_group(pgid: u32, signal: i32) {
    // SAFETY: kill takes scalar arguments; a negative PID addresses the group.
    unsafe { libc::kill(-(pgid as i32), signal) };
}

fn runner_alive(pid: i64) -> bool {
    // Unknown liveness cannot establish that it is safe to take the lock.
    process_liveness(pid) != Liveness::Gone
}

fn holder_alive(pid: i64, started: &str) -> bool {
    trk_core::system::process_started_before(pid, started)
}

fn group_alive(pgid: i64) -> bool {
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
    String::from_utf8_lossy(&out.stdout).lines().any(|line| {
        let mut fields = line.split_whitespace();
        fields.next().and_then(|s| s.parse::<i64>().ok()) == Some(pgid)
            && !fields.next().is_some_and(|s| s.starts_with('Z'))
    })
}

/// Signal handlers only set a flag; ordinary control flow owns all cleanup.
struct Interrupt {
    signal: Arc<AtomicUsize>,
    handlers: Vec<signal_hook::SigId>,
}

impl Interrupt {
    fn new() -> std::io::Result<Self> {
        let mut interrupt = Self {
            signal: Arc::new(AtomicUsize::new(0)),
            handlers: Vec::with_capacity(3),
        };
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            interrupt.handlers.push(signal_hook::flag::register_usize(
                signal,
                Arc::clone(&interrupt.signal),
                signal as usize,
            )?);
        }
        Ok(interrupt)
    }

    fn check(&self) -> std::io::Result<()> {
        match self.signal.load(Ordering::Relaxed) {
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

/// Old runners wrote these files. Only remove recognized logs whose process is
/// definitely gone; the caller holds the queue lock, so no condition can race us.
fn clean_check_logs(env: &Env) -> std::io::Result<()> {
    let entries = match std::fs::read_dir(env.checks_dir()) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".log"))
            .and_then(|name| name.rsplit_once('-'))
            .and_then(|(_, pid)| pid.parse::<i64>().ok())
        else {
            continue;
        };
        if !runner_alive(pid) && entry.file_type()?.is_file() {
            std::fs::remove_file(entry.path())?;
        }
    }
    Ok(())
}

/// Drain output without blocking timeout/signal handling or growing a file.
struct CheckOutput {
    reader: UnixStream,
    tail: VecDeque<u8>,
    truncated: bool,
    eof: bool,
}

impl CheckOutput {
    /// Limit each drain so a continuously writing child cannot starve the
    /// runner. After group cleanup this also bounds reads from escaped writers.
    fn drain(&mut self) -> std::io::Result<bool> {
        let mut buf = [0; CHECK_OUTPUT_TAIL];
        for _ in 0..128 {
            let n = match self.reader.read(&mut buf) {
                Ok(0) => {
                    self.eof = true;
                    return Ok(false);
                }
                Ok(n) => n,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => return Ok(true),
                Err(e) => return Err(e),
            };
            let discard = (self.tail.len() + n).saturating_sub(CHECK_OUTPUT_TAIL);
            self.truncated |= discard > 0;
            self.tail.drain(..discard);
            self.tail.extend(&buf[..n]);
        }
        Ok(true)
    }

    fn wait(&self) -> std::io::Result<()> {
        if self.eof {
            std::thread::sleep(Duration::from_millis(50));
            return Ok(());
        }
        let mut fd = libc::pollfd {
            fd: self.reader.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: fd points to one initialized pollfd for the duration of poll.
        if unsafe { libc::poll(&mut fd, 1, 50) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                return Err(e);
            }
        }
        Ok(())
    }

    fn finish(mut self, suffix: &str) -> String {
        const TRUNCATED: &str = "[trk] output truncated; showing tail\n";
        let text = String::from_utf8_lossy(self.tail.make_contiguous());
        // Lossy UTF-8 decoding and the timeout diagnostic must fit the same
        // budget as the captured bytes, including the truncation marker.
        let truncated = self.truncated || text.len() + suffix.len() > CHECK_OUTPUT_TAIL;
        let marker = if truncated { TRUNCATED } else { "" };
        let budget = CHECK_OUTPUT_TAIL - marker.len() - suffix.len();
        let mut start = text.len().saturating_sub(budget);
        while !text.is_char_boundary(start) {
            start += 1;
        }
        let mut output = String::with_capacity(marker.len() + text.len() - start + suffix.len());
        output.push_str(marker);
        output.push_str(&text[start..]);
        output.push_str(suffix);
        output
    }
}

/// Run the condition with `sh -c` in its own process group, with stdout and stderr
/// captured together, for at most `timeout`.
fn run_check(
    env: &Env,
    issue: &Issue,
    check: &str,
    p: &Place,
    timeout: Duration,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> std::io::Result<CheckRun> {
    let (reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    let mut output = CheckOutput {
        reader,
        tail: VecDeque::with_capacity(CHECK_OUTPUT_TAIL),
        truncated: false,
        eof: false,
    };
    let err = writer.try_clone()?;
    let mut cmd = Command::new("sh");
    // The gate prevents a crash between spawn and durable group registration
    // from leaving an untracked command running. EOF means do not execute.
    cmd.args([
        "-c",
        "IFS= read -r start || exit 125; [ \"$start\" = run ] || exit 125; exec sh -c \"$1\"",
        "trk-condition",
        check,
    ])
    .current_dir(&p.cwd)
    .stdin(Stdio::piped())
    .stdout(OwnedFd::from(writer))
    .stderr(OwnedFd::from(err))
    .env("TRK_ISSUE", &issue.id)
    .env("TRK_WORKTREE", &p.cwd)
    .env("TRK_BRANCH", &p.branch)
    .env("TRK_BASE", env.base())
    .env("TRK_VERIFY", &env.user.run.verify)
    .env("TRK_DIR", env.dir_env())
    // The check is not an agent: it must not inherit a session's identity.
    .env_remove("TRK_ACTOR")
    .env_remove("TRK_RUN_ID")
    .env_remove("TRK_AUTHORITY_GENERATION")
    .process_group(0);
    match &p.repo {
        Some(r) => cmd.env("TRK_REPO", r),
        None => cmd.env_remove("TRK_REPO"),
    };
    interrupt.check()?;
    lock.start(&mut cmd)?;
    drop(cmd);
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        interrupt.check()?;
        let busy = output.drain()?;
        if let Some(st) = lock.child.as_mut().unwrap().try_wait()? {
            break Some(st);
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            break None;
        }
        if !busy {
            output.wait()?;
        }
    };
    // Also stop background descendants after a successful shell exit.
    lock.finish()?;
    interrupt.check()?;
    output.drain()?;
    let diagnostic = if timed_out {
        format!(
            "\n[trk] killed after {}s: the condition timeout ([queue] timeout in config.toml)\n",
            timeout.as_secs()
        )
    } else {
        String::new()
    };
    Ok(CheckRun {
        exit: status.and_then(|s| s.code()),
        timed_out,
        output: output.finish(&diagnostic),
    })
}

#[derive(Default)]
struct Pass {
    results: Vec<CheckView>,
    gc: Option<Value>,
}

/// Cleanup is advisory and separate from recording condition outcomes. Real passes
/// already own the queue lock; previews only inspect queue ownership.
fn sweep(env: &Env, a: &CheckArgs) -> Option<Value> {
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
                    } else {
                        lines
                            .last_mut()
                            .unwrap()
                            .push_str(&format!("; {} {reasons}", r.warning("skipped")));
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
    executable: &Executable,
    completed: &[CheckView],
    collect_gc: bool,
) -> Result<std::result::Result<Pass, Value>> {
    // Snapshot the queue only after ownership: a resume may have completed
    // between an earlier snapshot and lock acquisition.
    let mut queue_lock = if a.dry_run {
        None
    } else {
        interrupt.check()?;
        match lock(env, env.actor()?)? {
            Ok(l) => Some(l),
            Err(holder) => return Ok(Err(holder)),
        }
    };
    let result = pass_locked(
        env,
        a,
        interrupt,
        executable,
        completed,
        collect_gc,
        queue_lock.as_mut(),
    );
    if let Some(lock) = queue_lock.as_mut() {
        lock.release()?;
    }
    result
}

/// Ownership cleanup runs in `pass` even when execution or recording fails.
fn pass_locked(
    env: &Env,
    a: &CheckArgs,
    interrupt: &Interrupt,
    executable: &Executable,
    completed: &[CheckView],
    collect_gc: bool,
    mut queue_lock: Option<&mut Lock<'_>>,
) -> Result<std::result::Result<Pass, Value>> {
    let actor = env.actor()?.to_string();
    let timeout = env.check_timeout()?;
    let mut store = env.store()?;
    if queue_lock.is_some() {
        clean_check_logs(env)?;
    }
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
                        "{} is {}{}; there is no condition to run",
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
    if a.dry_run {
        let mut out = vec![];
        for i in &queue {
            let p = place(env, i);
            out.push(CheckView {
                issue: i.id.clone(),
                title: i.title.clone(),
                outcome: CheckOutcome::WouldRun(CheckPreview {
                    check: i.waiting_check.clone(),
                    reason: i.waiting_reason.clone(),
                    cwd: p.as_ref().ok().map(|p| p.cwd.clone()),
                    problem: p.err(),
                }),
            });
        }
        return Ok(Ok(Pass {
            results: out,
            gc: collect_gc.then(|| sweep(env, a)).flatten(),
        }));
    }
    interrupt.check()?;
    let lock = queue_lock.as_mut().unwrap();
    let mut out = vec![];
    for i in &queue {
        interrupt.check()?;
        if executable.changed()? {
            break;
        }
        let (current, revision, accepted) = store.read(None, |c| {
            Ok((
                c.issue(&i.id)?,
                c.issue_revision(&i.id)?,
                c.accepted_wait(&i.id)?,
            ))
        })?;
        let Some(accepted) = accepted else {
            continue;
        };
        if current.state != State::Waiting
            || matches!(accepted.payload, trk_core::waits::WaitPayload::Manual)
        {
            continue;
        }
        // A pending isolated script grants only a scheduled fresh observation.
        // Explicit IDs and --all must not turn it into an unscheduled replay.
        if let trk_core::waits::WaitPayload::Gated { gate } = &accepted.payload
            && gate.handler.get("executor").is_some()
            && current.last_check_at.is_some()
            && let Some(next) = current.next_check_at.as_deref()
            && let Ok(next) = next.parse::<jiff::Timestamp>()
            && store.read(None, |c| Ok(c.now < next))?
        {
            continue;
        }
        let i = &current;
        let check = i.waiting_check.clone().unwrap_or_default();
        store.write(&actor, false, |c| {
            c.check_lock_current(lock.pid, hostname(), Some(&i.id), timeout.as_secs() as i64)
        })?;
        let started = Instant::now();
        let mut gate_record = None;
        let run = if let trk_core::waits::WaitPayload::Gated { gate: pinned } = &accepted.payload {
            gate_record = gate::observe(
                env, i, &accepted, pinned, &mut store, &actor, lock, interrupt,
            )?;
            gate_record.as_ref().map_or_else(
                || CheckRun {
                    exit: None,
                    timed_out: false,
                    output: "Accepted wait changed during execution.".into(),
                },
                |record| gate::telemetry(&record.evidence),
            )
        } else {
            match place(env, i) {
                Ok(p) => match run_check(env, i, &check, &p, timeout, lock, interrupt) {
                    Ok(run) => run,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::Interrupted || lock.child.is_some() =>
                    {
                        return Err(e.into());
                    }
                    Err(e) => CheckRun {
                        exit: None,
                        timed_out: false,
                        output: format!("[trk] could not start the condition: {e}\n"),
                    },
                },
                Err(why) => CheckRun {
                    exit: None,
                    timed_out: false,
                    output: format!("[trk] {why}\n"),
                },
            }
        };
        let named = matches!(accepted.payload, trk_core::waits::WaitPayload::Gated { .. });
        let check = gate_record.as_ref().map_or(check, |record| {
            let trk_core::waits::WaitPayload::Gated { gate } = &record.accepted.payload else {
                unreachable!("gate results have gated acceptance");
            };
            format!(
                "Named gate {}; exact durable result {}",
                gate.gate, record.result_id
            )
        });
        let duration_ms = started.elapsed().as_millis() as u64;
        store.write(&actor, false, |c| {
            c.check_lock_current(lock.pid, hostname(), None, timeout.as_secs() as i64)
        })?;
        interrupt.check()?;
        let pass_wake = run.exit == Some(0) && !run.timed_out && i.waiting_on_pass == OnPass::Wake;
        let failed = !(named && gate_record.is_none())
            && (run.timed_out || !matches!(run.exit, Some(0 | CHECK_RETRY_EXIT)));
        let mut wake = WakeDisposition {
            status: WakeStatus::NotRequested,
            detail: "This condition result does not request a session wake.".into(),
            next_action: None,
        };
        let session = if failed && i.wake_count >= env.user.check.max_wakes {
            wake = WakeDisposition {
                status: WakeStatus::WakeCapExhausted,
                detail: format!(
                    "The failed-condition wake cap of {} is exhausted; no wake was attempted.",
                    env.user.check.max_wakes
                ),
                next_action: Some(format!(
                    "Inspect `trk show {} --with notes`; a human may run `trk run {}` to start a tracked replacement while it is open.",
                    i.id, i.id
                )),
            };
            None
        } else if pass_wake || failed {
            match crate::run::waiting_session(env, &i.id)? {
                Ok(session) => Some(session),
                Err(problem) => {
                    wake = problem;
                    None
                }
            }
        } else {
            None
        };
        let (mut result, mut recorded_revision) = store.write(&actor, false, |c| {
            let result = if let Some(record) = &gate_record {
                c.restore_gate_result(&i.id, &record.result_id, session.as_ref().map(|s| s.claim))?
            } else if named {
                CheckResult::Skipped
            } else {
                c.check_record(
                    &i.id,
                    &check,
                    revision,
                    &run,
                    session.as_ref().map(|s| s.claim),
                )?
            };
            Ok((result, c.issue_revision(&i.id)?))
        })?;
        if let CheckResult::PassWoken { claim } = result {
            let message = format!(
                "The waiting condition passed for {}. Your claim has been restored with a fresh lease. \
                 Complete the pending work under the selected workflow and delivery policy. \
                 The issue is not closed and dependents remain blocked. Another successful \
                 pass-wake requires explicit one-shot human authorization.\n\nPending work: {}\n\nCondition:\n{check}",
                i.id,
                i.waiting_reason
                    .as_deref()
                    .unwrap_or("(no reason supplied)"),
            );
            if let Err(problem) = deliver_wake(
                &store,
                i,
                claim,
                session.as_ref(),
                &actor,
                "condition-pass-wake",
                &message,
            ) {
                wake = problem;
                let reopened = store.write(&actor, false, |c| {
                    let reopened = c.check_wake_failed(&i.id, claim)?;
                    recorded_revision = c.issue_revision(&i.id)?;
                    Ok(reopened)
                })?;
                result = if reopened {
                    CheckResult::PassReopened
                } else {
                    CheckResult::Skipped
                };
            } else {
                wake = delivered_wake();
                store.write(&actor, false, |c| {
                    c.record_wait_delivery(
                        &i.id,
                        claim,
                        "delivered",
                        "Wake delivered to the original waiting session.",
                    )?;
                    Ok(())
                })?;
            }
        } else if let CheckResult::Woken { claim } = result {
            let wake_count = store.read(None, |c| Ok(c.issue(&i.id)?.wake_count))?;
            let reason = if run.timed_out {
                "timed out".to_string()
            } else {
                run.exit
                    .map(|code| format!("exited with status {code}"))
                    .unwrap_or_else(|| "could not run".to_string())
            };
            let output = run.output.trim_end();
            let mut start = output.len().saturating_sub(CHECK_OUTPUT_TAIL);
            while !output.is_char_boundary(start) {
                start += 1;
            }
            let message = format!(
                "The waiting condition failed for {} ({reason}; wake {wake_count} of {}). Your claim has been restored. \
                 Address the failure using the condition output below and the issue's notes. \
                 Then end the session again, normally by calling wait with a corrected condition, \
                 or release if the failure cannot be fixed by this session.\
                 \n\nCondition:\n{check}\n\nOutput:\n{}",
                i.id,
                env.user.check.max_wakes,
                if output.is_empty() {
                    "(no output)"
                } else {
                    &output[start..]
                },
            );
            if let Err(problem) = deliver_wake(
                &store,
                i,
                claim,
                session.as_ref(),
                &actor,
                "condition-wake",
                &message,
            ) {
                wake = problem;
                let reopened = store.write(&actor, false, |c| {
                    let reopened = c.check_wake_failed(&i.id, claim)?;
                    recorded_revision = c.issue_revision(&i.id)?;
                    Ok(reopened)
                })?;
                result = if reopened {
                    CheckResult::Failed
                } else {
                    CheckResult::Skipped
                };
            } else {
                wake = delivered_wake();
                store.write(&actor, false, |c| {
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
                "Informational update: the waiting condition passed for {}. The issue is closed; no further action is required.",
                i.id
            );
            let _ = crate::run::notify_waiting_session(env, &i.id, &message, true);
        }
        if result == CheckResult::Skipped {
            wake = WakeDisposition {
                status: WakeStatus::Stale,
                detail: format!(
                    "{} changed while running its condition or delivering; newer state was left untouched. {}",
                    i.id, wake.detail
                ),
                next_action: Some(format!(
                    "Inspect `trk show {}` before further action.",
                    i.id
                )),
            };
        }
        store.write(&actor, false, |c| {
            if c.issue_revision(&i.id)? != recorded_revision {
                wake.status = WakeStatus::Stale;
                wake.detail
                    .push_str(" Newer lifecycle state was left untouched.");
                wake.next_action = Some(format!(
                    "Inspect `trk show {}` before further action.",
                    i.id
                ));
            }
            c.check_run_record(&i.id, result, &run, duration_ms, Some(&wake))
        })?;
        let now = store.read(None, |c| c.issue(&i.id))?;
        out.push(CheckView {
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
        });
    }
    let gc = collect_gc.then(|| sweep(env, a)).flatten();
    Ok(Ok(Pass { results: out, gc }))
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
    issue: &Issue,
    claim: i64,
    session: Option<&crate::run::WaitingSession>,
    actor: &str,
    source: &str,
    message: &str,
) -> std::result::Result<(), WakeDisposition> {
    let unchanged = store.read(None, |c| {
        Ok(c.issue(&issue.id)?.state == State::Claimed
            && c.active_claim(&issue.id)?
                .is_some_and(|active| active.id == claim))
    });
    if !matches!(unchanged, Ok(true)) {
        return Err(WakeDisposition {
            status: WakeStatus::Stale,
            detail: "The restored claim changed before delivery; no wake was sent.".into(),
            next_action: Some(format!(
                "Inspect `trk show {}` before further action.",
                issue.id
            )),
        });
    }
    session
        .expect("restoration requires selected session")
        .deliver(&issue.id, source, actor, message)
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
        CheckOutcome::PassReopened(_) => format!(
            "{} {id}  {}  {title}",
            r.warning("!"),
            r.warning("passed → open, post-pass work pending")
        ),
        CheckOutcome::Retry(run) => format!(
            "{} {id}  {}  {title}",
            r.activity("◷"),
            r.activity(&format!(
                "retry (exit {CHECK_RETRY_EXIT}), next {}",
                run.next_check_at.as_deref().map(until).unwrap_or_default()
            ))
        ),
        CheckOutcome::Failed(run) | CheckOutcome::Woken(run) => format!(
            "{} {id}  {} → {}, output in a note  {title}",
            r.failure("✗"),
            r.failure(&if run.timed_out {
                "timed out".to_string()
            } else {
                match run.exit {
                    Some(c) => format!("failed (exit {c})"),
                    None => "could not run".to_string(),
                }
            }),
            if matches!(&v.outcome, CheckOutcome::Woken(_)) {
                "claimed, session woken"
            } else {
                "open"
            }
        ),
        CheckOutcome::Skipped(_) => format!(
            "{} {id}  {}  {title}",
            r.warning("-"),
            r.warning("changed while running its condition or delivering its wake")
        ),
        CheckOutcome::WouldRun(preview) => {
            let mut s = format!(
                "{id}  {title}\n    {}  {}",
                r.activity("condition"),
                preview.check.as_deref().unwrap_or("")
            );
            if let Some(c) = &preview.cwd {
                s.push_str(&format!("\n    {}     {}", r.activity("in"), c.display()));
            }
            if let Some(p) = &preview.problem {
                s.push_str(&format!("\n    {} {p}", r.failure("✗")));
            }
            s
        }
    };
    if let CheckOutcome::Failed(run) | CheckOutcome::PassReopened(run) = &v.outcome
        && let Some(wake) = &run.wake
    {
        text.push_str(&format!("\n    {}", wake.detail));
        if let Some(action) = &wake.next_action {
            text.push_str(&format!("\n    {action}"));
        }
    }
    text
}

fn busy_text(h: &Value) -> String {
    if h["pid"].as_i64() == Some(i64::from(std::process::id()))
        && hostname().is_some_and(|host| h["host"].as_str() == Some(host))
    {
        return format!(
            "waiting queue ownership is retained by this runner (pid {}, pgid {}); its condition process group may still be running. Stop this runner and inspect the group before recovery",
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

pub fn unlock(env: &Env) -> Result<Out> {
    let actor = env.actor()?;
    if ActorId::parse(actor)?.is_agent() {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may unlock the waiting queue",
        )
        .with_hint("ask the human to inspect the holder and run `trk queue unlock`"));
    }
    let mut store = env.store()?;
    let holder = store.read(None, |c| c.check_lock())?;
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
        .with_hint("stop the runner and its condition process group before unlocking"));
    }
    let unlocked = store.write(actor, false, |c| c.check_lock_unlock(holder.as_ref()))?;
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
        None => "waiting queue is not locked; nothing done".to_string(),
    };
    Ok(Out::Text(
        text,
        json!({"unlocked": unlocked, "holder": holder}),
    ))
}

/// Read-only queue inspection, including human waits and independent lock status.
pub fn list(env: &Env) -> Result<Out> {
    let store = env.store()?;
    let (issues, queue, lock) = store.read(env.actor.as_deref(), |c| {
        Ok((
            c.list("state=waiting", Some("next-run"), None)?,
            c.queue()?,
            c.check_lock()?,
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
        text.push_str(&format!(
            "; locked by pid {} on {} since {} (pgid {})\n",
            lock["pid"], lock["host"], lock["started_at"], lock["pgid"],
        ));
    } else {
        text.push_str("; unlocked\n");
    }
    if issues.is_empty() {
        text.push_str("no waiting issues");
    } else {
        let mut table = comfy_table::Table::new();
        table.load_style(comfy_table::presets::NOTHING);
        table.set_header(["ISSUE", "CONDITION", "REASON", "NEXT RUN", "LAST EXIT"]);
        for issue in &issues {
            let waiting = issue
                .waiting
                .as_ref()
                .expect("waiting issue has waiting details");
            table.add_row([
                issue.id.as_str(),
                waiting.check.as_deref().unwrap_or("(human decision)"),
                waiting.reason.as_deref().unwrap_or(""),
                waiting.next_check_at.as_deref().unwrap_or(""),
                waiting
                    .last_check_exit
                    .map(|n| n.to_string())
                    .as_deref()
                    .unwrap_or(""),
            ]);
        }
        text.push_str(&table.to_string());
    }
    Ok(Out::Text(
        text,
        json!({"issues": issues, "queue_runner": queue.runner, "queue": queue, "lock": lock}),
    ))
}

pub fn check(
    env: &Env,
    a: CheckArgs,
    mut completed: Vec<CheckView>,
    renderer: &Renderer,
) -> Result<Out> {
    let executable = Executable::new()?;
    let interrupt = Interrupt::new()?;
    let mut seen_skips = HashSet::new();
    if let Some(pause) = &a.watch {
        let pause = parse_duration(pause.as_deref().unwrap_or(WATCH_PAUSE))?;
        let pause = Duration::from_secs(pause.as_secs().max(1) as u64);
        let watch = watch::Watch::register(env, pause)?;
        // Keep one read connection for cheap deadline/ownership polls.
        let store = env.store()?;
        let mut next_gc = Instant::now();
        // Runs until interrupted; each result is printed as it happens.
        loop {
            if !watch.enabled(&store)? {
                return Ok(Out::Silent(json!({"disabled": true})));
            }
            lifecycle::bound_log(&env.dir)?;
            interrupt.check()?;
            if executable.changed()? {
                executable.restart(env, &completed, watch.managed())?;
            }
            let collect_gc = Instant::now() >= next_gc;
            let mut busy = false;
            let mut failed = false;
            watch.pass(false)?;
            match pass(env, &a, &interrupt, &executable, &completed, collect_gc) {
                Ok(Ok(pass)) => {
                    if collect_gc {
                        next_gc = Instant::now() + pause;
                    }
                    for r in &pass.results {
                        println!("{}", line(r, renderer));
                    }
                    for line in gc_lines(pass.gc.as_ref(), &mut seen_skips, renderer) {
                        println!("{line}");
                    }
                    completed.extend(pass.results);
                }
                Ok(Err(holder)) => {
                    busy = true;
                    if holder["pid"].as_i64() == Some(i64::from(std::process::id()))
                        && hostname().is_some_and(|host| holder["host"].as_str() == Some(host))
                    {
                        return Err(Error::new(Code::InvalidState, busy_text(&holder)));
                    }
                    eprintln!("{}", renderer.warning(&busy_text(&holder)));
                }
                Err(e) => {
                    if interrupt.check().is_ok() {
                        lifecycle::failure(env, &e.message())?;
                    }
                    failed = true;
                    if matches!(&e, Error::Coded(error) if error.detail.get("queue_lock_release_failed") == Some(&Value::Bool(true)))
                    {
                        return Err(e);
                    }
                    eprintln!("{} {}", renderer.failure("error:"), e.message());
                }
            }
            watch.pass(true)?;
            lifecycle::bound_log(&env.dir)?;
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
            let mut control_poll = Instant::now();
            let mut due_at = until;
            if due_driven {
                watch.next_pass(until)?;
            }
            loop {
                let now = Instant::now();
                if now >= until {
                    break;
                }
                interrupt.check()?;
                if now >= control_poll {
                    if !watch.enabled(&store)? {
                        return Ok(Out::Silent(json!({"disabled": true})));
                    }
                    lifecycle::bound_log(&env.dir)?;
                    if executable.changed()? {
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
                std::thread::sleep(
                    due_at
                        .min(until)
                        .min(control_poll)
                        .saturating_duration_since(Instant::now()),
                );
            }
            completed.clear();
        }
    }
    if executable.changed()? {
        executable.restart(env, &completed, false)?;
    }
    match pass(env, &a, &interrupt, &executable, &completed, true)? {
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
                    renderer.activity("no waiting issue has a condition")
                } else {
                    renderer.activity("no condition is due")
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
