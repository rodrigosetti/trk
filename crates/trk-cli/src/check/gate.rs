//! All named handlers use this protocol, independent of their name or provider.
use super::*;
use trk_core::gate::{
    GateObservation, GateOutcome, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, RunnerError, RunnerErrorKind,
};
use trk_core::waits::{AcceptedWait, GateEvidence, GatedWait};

#[derive(serde::Serialize)]
struct Request<'a> {
    protocol: trk_core::gate::GateProtocol,
    inputs: &'a Value,
    context: &'a Value,
    execution: Execution<'a>,
}

#[derive(serde::Serialize)]
struct Execution<'a> {
    issue: &'a str,
    wait_id: &'a str,
    revision: i64,
    attempt_id: &'a str,
    definition_fingerprint: &'a str,
    accepted_at: &'a str,
    started_at: &'a str,
    timeout_ms: u128,
    stdout_bytes: usize,
    stderr_bytes: usize,
}

pub(super) fn failure(kind: RunnerErrorKind, code: &str, detail: &str) -> GateEvidence {
    GateEvidence::RunnerError {
        error: RunnerError::new(kind, code, detail),
    }
}

struct Capture {
    reader: UnixStream,
    bytes: Vec<u8>,
    total: usize,
    limit: usize,
}

impl Capture {
    fn new(limit: usize) -> std::io::Result<(Self, UnixStream)> {
        let (reader, writer) = UnixStream::pair()?;
        reader.set_nonblocking(true)?;
        Ok((
            Self {
                reader,
                bytes: Vec::new(),
                total: 0,
                limit,
            },
            writer,
        ))
    }

    fn drain(&mut self) -> std::io::Result<()> {
        let mut buffer = [0; 4096];
        // Bound each visit as well as memory: a writer cannot starve the clock.
        for _ in 0..16 {
            match self.reader.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    self.total = self.total.saturating_add(n);
                    let keep = n.min(self.limit.saturating_sub(self.bytes.len()));
                    self.bytes.extend_from_slice(&buffer[..keep]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn overflow(&self) -> bool {
        self.total > self.limit
    }
}

pub(super) fn execute(
    env: &Env,
    issue: &Issue,
    accepted: &AcceptedWait,
    gate: &GatedWait,
    attempt: &str,
    started_at: &str,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> Result<GateEvidence> {
    if let Err(error) = crate::gates::revalidate(env, &issue.id, gate) {
        return Ok(failure(
            RunnerErrorKind::Execution,
            "handler_revoked",
            &error.to_string(),
        ));
    }
    let result = execute_inner(env, accepted, gate, attempt, started_at, lock, interrupt);
    // Cleanup is mandatory even when spawn, capture, or request authorization fails.
    lock.finish()?;
    interrupt.check()?;
    if let Err(error) = crate::gates::revalidate(env, &issue.id, gate) {
        return Ok(failure(
            RunnerErrorKind::Execution,
            "handler_changed",
            &error.to_string(),
        ));
    }
    match result {
        Ok(evidence) => Ok(evidence),
        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => Err(error.into()),
        Err(error) => Ok(failure(
            RunnerErrorKind::Execution,
            "execution_failed",
            &error.to_string(),
        )),
    }
}

fn execute_inner(
    env: &Env,
    accepted: &AcceptedWait,
    gate: &GatedWait,
    attempt: &str,
    started_at: &str,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> std::io::Result<GateEvidence> {
    let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let argv = gate.handler["argv"]
        .as_array()
        .ok_or_else(|| invalid("missing pinned handler argv"))?;
    let argv: Vec<&str> = argv
        .iter()
        .map(|arg| {
            arg.as_str()
                .ok_or_else(|| invalid("non-string handler argument"))
        })
        .collect::<std::io::Result<_>>()?;
    if argv.is_empty() || gate.handler["protocol"] != "gate-v1" {
        return Err(invalid("unsupported pinned handler protocol"));
    }
    let cwd = gate.handler["cwd"]
        .as_str()
        .ok_or_else(|| invalid("missing pinned handler working directory"))?;
    let timeout = Duration::from_millis(gate.schedule.timeout_ms)
        .min(env.check_timeout().map_err(std::io::Error::other)?);
    std::fs::create_dir_all(env.checks_dir())?;
    let mut request = tempfile::NamedTempFile::new_in(env.checks_dir())?;
    serde_json::to_writer(
        &mut request,
        &Request {
            protocol: trk_core::gate::GateProtocol::V1,
            inputs: &gate.inputs,
            context: &gate.context,
            execution: Execution {
                issue: gate.context["issue"]
                    .as_str()
                    .ok_or_else(|| invalid("missing trusted issue identity"))?,
                wait_id: &accepted.wait_id,
                revision: accepted.revision,
                attempt_id: attempt,
                definition_fingerprint: &gate.definition_fingerprint,
                accepted_at: &accepted.accepted_at,
                started_at,
                timeout_ms: timeout.as_millis(),
                stdout_bytes: MAX_STDOUT_BYTES,
                stderr_bytes: MAX_STDERR_BYTES,
            },
        },
    )?;
    request.flush()?;
    if request.as_file().metadata()?.len() > trk_core::gate::MAX_REQUEST_BYTES {
        return Ok(failure(
            RunnerErrorKind::Protocol,
            "request_limit",
            "gate-v1 request exceeds 128 KiB",
        ));
    }
    let (mut stdout, out) = Capture::new(MAX_STDOUT_BYTES)?;
    let (mut stderr, err) = Capture::new(MAX_STDERR_BYTES)?;
    let mut command = Command::new("/bin/sh");
    // Only this fixed spawn barrier is shell syntax. Authored argv is never parsed.
    command.args(["-c", "IFS= read -r start || exit 125; [ \"$start\" = run ] || exit 125; input=$1; shift; exec \"$@\" < \"$input\"", "trk-gate"])
        .arg(request.path()).args(argv)
        .current_dir(cwd).stdin(Stdio::piped())
        .stdout(OwnedFd::from(out)).stderr(OwnedFd::from(err))
        .env_remove("TRK_ACTOR").env_remove("TRK_RUN_ID")
        .env_remove("TRK_AUTHORITY_GENERATION").process_group(0);
    interrupt.check()?;
    lock.start_checked(
        &mut command,
        Some((
            gate.context["issue"]
                .as_str()
                .ok_or_else(|| invalid("missing trusted issue identity"))?,
            &accepted.wait_id,
            accepted.revision,
        )),
    )?;
    drop(command);
    let started = Instant::now();
    let mut timed_out = false;
    let status = loop {
        interrupt.check()?;
        stdout.drain()?;
        stderr.drain()?;
        if stdout.overflow() || stderr.overflow() {
            break None;
        }
        if let Some(status) = lock.child.as_mut().unwrap().try_wait()? {
            break Some(status);
        }
        if started.elapsed() >= timeout {
            timed_out = true;
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    lock.finish()?;
    stdout.drain()?;
    stderr.drain()?;
    if timed_out {
        return Ok(failure(
            RunnerErrorKind::Execution,
            "timeout",
            "named gate handler exceeded its pinned timeout",
        ));
    }
    if stdout.overflow() || stderr.overflow() {
        return Ok(failure(
            RunnerErrorKind::Protocol,
            "output_limit",
            "named gate handler exceeded the gate-v1 output bounds",
        ));
    }
    if !status.as_ref().is_some_and(|status| status.success()) {
        let secrets: Vec<String> = std::env::vars()
            .filter(|(key, _)| {
                let key = key.to_ascii_lowercase();
                ["token", "password", "secret", "credential", "authorization"]
                    .iter()
                    .any(|part| key.contains(part))
            })
            .map(|(_, value)| value)
            .collect();
        let secrets: Vec<&str> = secrets.iter().map(String::as_str).collect();
        let mut error = RunnerError::new(RunnerErrorKind::Execution, "nonzero_exit", "");
        let diagnostic = format!(
            "handler {}\n{}",
            status.map_or_else(
                || "did not exit normally".into(),
                |status| status.to_string()
            ),
            String::from_utf8_lossy(&stderr.bytes)
        );
        error.diagnostic =
            trk_core::gate::BoundedDiagnostic::capture(&diagnostic, MAX_STDERR_BYTES, &secrets);
        return Ok(GateEvidence::RunnerError { error });
    }
    match GateObservation::from_bytes(&gate.display, &stdout.bytes) {
        Ok(observation) => {
            // Handler-supplied receipts are claims, not independent broker proof.
            // No handler (including packaged handlers) may self-authorize landing.
            if observation.outcome == GateOutcome::Satisfied && gate.on_pass == OnPass::Close {
                return Ok(failure(
                    RunnerErrorKind::Protocol,
                    "unverified_completion",
                    "completion requires independently verified receipt bindings and broker attestations",
                ));
            }
            Ok(GateEvidence::Observation { observation })
        }
        Err(error) => Ok(failure(
            RunnerErrorKind::Protocol,
            "invalid_result",
            &error.to_string(),
        )),
    }
}

pub(super) fn telemetry(evidence: &GateEvidence) -> CheckRun {
    match evidence {
        GateEvidence::Observation { observation } => CheckRun {
            exit: Some(match observation.outcome {
                GateOutcome::Pending => CHECK_RETRY_EXIT,
                GateOutcome::Satisfied => 0,
                GateOutcome::NeedsAttention => 1,
            }),
            timed_out: false,
            output: observation.summary.clone(),
        },
        GateEvidence::RunnerError { error } => CheckRun {
            exit: None,
            timed_out: error.code == "timeout",
            output: format!("{}: {}", error.code, error.diagnostic.text),
        },
    }
}

pub(super) fn observe(
    env: &Env,
    issue: &Issue,
    accepted: &AcceptedWait,
    pinned: &GatedWait,
    store: &mut trk_core::Store,
    actor: &str,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> Result<Option<trk_core::waits::GateResultRecord>> {
    // A crash after durable observation but before disposition must not execute
    // again. Apply that exact result, subject to current revocation policy.
    if let Some(record) = store.read(None, |c| c.latest_gate_result(&accepted.wait_id))?
        && record.disposition.is_none()
    {
        if crate::gates::revalidate(env, &issue.id, pinned).is_ok() {
            return Ok(Some(record));
        }
        let attempt = format!("attempt-{}", uuid::Uuid::new_v4());
        return store.write(actor, false, |c| {
            c.record_gate_result(
                &issue.id,
                &accepted.wait_id,
                &attempt,
                &c.now.to_string(),
                failure(
                    RunnerErrorKind::Execution,
                    "handler_revoked",
                    "accepted handler policy changed before result application",
                ),
            )
        });
    }
    let reservation = store.write(actor, false, |c| {
        c.begin_gate_attempt(&issue.id, &accepted.wait_id)
    })?;
    let Some((attempt, started, fresh)) = reservation else {
        return Ok(None);
    };
    let evidence = if fresh {
        execute(
            env, issue, accepted, pinned, &attempt, &started, lock, interrupt,
        )?
    } else {
        failure(
            RunnerErrorKind::Execution,
            "interrupted_attempt",
            "previous runner stopped before durably recording this attempt; it was not executed again",
        )
    };
    store.write(actor, false, |c| {
        c.record_gate_result(&issue.id, &accepted.wait_id, &attempt, &started, evidence)
    })
}
