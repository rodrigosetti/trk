//! All named handlers use this protocol, independent of their name or provider.
use super::{
    CheckRun, Command, CommandExt, Duration, Env, Instant, Interrupt, Issue, Lock, OwnedFd, Read,
    Result, Stdio, UnixStream, Value, Write, json,
};
use trk_core::gate::{
    GateObservation, GateOutcome, MAX_STDERR_BYTES, MAX_STDOUT_BYTES, RunnerError, RunnerErrorKind,
};
use trk_core::model::CHECK_RETRY_EXIT;
use trk_core::waits::{AcceptedWait, GateEvidence, GatedWait};

#[path = "gate_receipt.rs"]
mod receipt;

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ScriptResult {
    protocol: String,
    wait_id: String,
    revision: i64,
    attempt_id: String,
    script_sha256: String,
    policy_id: String,
    target: String,
    exit_code: u8,
    summary: String,
}

fn residual_secrets() -> Vec<String> {
    std::env::vars()
        .filter(|(key, value)| {
            !value.is_empty()
                && ["token", "password", "secret", "credential", "authorization"]
                    .iter()
                    .any(|part| key.to_ascii_lowercase().contains(part))
        })
        .map(|(_, value)| value)
        .collect()
}

fn script_result(context: &Attempt<'_>, bytes: &[u8]) -> std::result::Result<Value, &'static str> {
    let gate = context.gate;
    let parameter = gate.handler["script_parameter"]
        .as_str()
        .ok_or("missing script binding")?;
    // Requiring the exact response shape also prevents passing arbitrary executor
    // output, credentials or script-controlled tool requests to a bundle handler.
    let mut result: ScriptResult =
        serde_json::from_slice(bytes).map_err(|_| "invalid isolated executor response")?;
    let profile = &gate.handler["execution"]["profile"];
    if result.protocol != "script-executor-v1"
        || result.wait_id != context.accepted.wait_id
        || result.revision != context.accepted.revision
        || result.attempt_id != context.id
        || Some(result.script_sha256.as_str()) != gate.inputs[parameter]["sha256"].as_str()
        || Some(result.policy_id.as_str()) != profile["policy_id"].as_str()
        || Some(result.target.as_str()) != profile["target"].as_str()
    {
        return Err("isolated executor response does not bind this script, policy and attempt");
    }
    if result.summary.len() > trk_core::gate::MAX_SUMMARY_BYTES {
        return Err("isolated executor summary exceeds evidence limit");
    }
    for secret in residual_secrets() {
        result.summary = result.summary.replace(&secret, "[REDACTED]");
    }
    result.summary = trk_core::gate::sanitize_text(&result.summary);
    serde_json::to_value(result).map_err(|_| "invalid isolated executor evidence")
}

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
    pending_work: &'a str,
    started_at: &'a str,
    timeout_ms: u128,
    stdout_bytes: usize,
    stderr_bytes: usize,
    capabilities: &'a Value,
    recovery: bool,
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
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => (),
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn overflow(&self) -> bool {
        self.total > self.limit
    }
}

#[derive(Clone, Copy)]
struct Attempt<'a> {
    env: &'a Env,
    issue: &'a Issue,
    accepted: &'a AcceptedWait,
    gate: &'a GatedWait,
    id: &'a str,
    started_at: &'a str,
    recovery: bool,
}

fn execute(
    context: &Attempt<'_>,
    attestations: &mut Value,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> Result<GateEvidence> {
    let Attempt {
        env,
        issue,
        gate,
        accepted,
        ..
    } = *context;
    if let Err(error) = crate::gates::revalidate(env, issue, accepted, gate) {
        return Ok(failure(
            RunnerErrorKind::Execution,
            "handler_revoked",
            &error.to_string(),
        ));
    }
    let result = execute_inner(context, attestations, lock, interrupt);
    // Cleanup is mandatory even when spawn, capture, or request authorization fails.
    lock.finish()?;
    interrupt.check()?;
    if let Err(error) = crate::gates::revalidate(env, issue, accepted, gate) {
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

fn handler_environment(command: &mut Command, env: &Env, scripted: bool) {
    if scripted {
        // The fixed operator transport and result mapper receive no inherited
        // credentials, tracker authority, home or agent environment.
        command.env_clear().env("PATH", "/usr/bin:/bin");
    } else {
        crate::env::clear_git_context(command).env("TRK_HOME", &env.loc.home.dir);
        crate::server::drain::launcher_continuation(command);
    }
}

fn invoke(
    context: &Attempt<'_>,
    lock: &mut Lock<'_>,
    handler: &Value,
    capabilities: &Value,
    deadline: Instant,
    interrupt: &Interrupt,
    executor: bool,
) -> std::io::Result<std::result::Result<Vec<u8>, GateEvidence>> {
    let Attempt {
        env,
        accepted,
        gate,
        id: attempt,
        started_at,
        recovery,
        ..
    } = *context;
    let invalid = |message| std::io::Error::new(std::io::ErrorKind::InvalidData, message);
    let argv = handler["argv"]
        .as_array()
        .ok_or_else(|| invalid("missing pinned handler argv"))?;
    let argv: Vec<&str> = argv
        .iter()
        .map(|arg| {
            arg.as_str()
                .ok_or_else(|| invalid("non-string handler argument"))
        })
        .collect::<std::io::Result<_>>()?;
    if argv.is_empty() {
        return Err(invalid("empty pinned executable argv"));
    }
    let cwd = handler["cwd"]
        .as_str()
        .ok_or_else(|| invalid("missing pinned handler working directory"))?;
    let timeout = deadline.saturating_duration_since(Instant::now());
    if timeout.is_zero() {
        return Ok(Err(failure(
            RunnerErrorKind::Execution,
            "timeout",
            "gate attempt deadline exhausted",
        )));
    }
    std::fs::create_dir_all(env.loc.home.checks_dir())?;
    std::fs::create_dir_all(env.loc.home.checks_dir().join("operations"))?;
    let mut request = tempfile::NamedTempFile::new_in(env.loc.home.checks_dir())?;
    let scripted = gate.handler.get("executor").is_some();
    let mut trusted_context = gate.context.clone();
    if !scripted {
        trusted_context["operation_dir"] = json!(
            std::fs::canonicalize(env.loc.home.checks_dir().join("operations"))?
                .join(&accepted.wait_id)
        );
    }
    let execution = Execution {
        issue: gate.context["issue"]
            .as_str()
            .ok_or_else(|| invalid("missing trusted issue identity"))?,
        wait_id: &accepted.wait_id,
        revision: accepted.revision,
        attempt_id: attempt,
        definition_fingerprint: &gate.definition_fingerprint,
        accepted_at: &accepted.accepted_at,
        pending_work: &accepted.pending_work,
        started_at,
        timeout_ms: timeout.as_millis(),
        stdout_bytes: MAX_STDOUT_BYTES,
        stderr_bytes: MAX_STDERR_BYTES,
        capabilities,
        recovery,
    };
    if executor {
        let parameter = gate.handler["script_parameter"]
            .as_str()
            .ok_or_else(|| invalid("missing script parameter binding"))?;
        let mut profile = gate.handler["execution"]["profile"].clone();
        // Executable paths and provisioning provenance are not sandbox inputs.
        if let Some(profile) = profile.as_object_mut() {
            profile.remove("argv");
            profile.remove("enabled");
        }
        serde_json::to_writer(
            &mut request,
            &json!({
                "protocol": "script-executor-v1",
                "script": if recovery { Value::Null } else { gate.inputs[parameter].clone() },
                "context": {
                    "context": gate.handler["execution"]["context"],
                    "profile": profile,
                },
                "execution": execution,
            }),
        )?;
    } else {
        serde_json::to_writer(
            &mut request,
            &Request {
                protocol: trk_core::gate::GateProtocol::V1,
                inputs: if scripted { &Value::Null } else { &gate.inputs },
                context: &trusted_context,
                execution,
            },
        )?;
    }
    request.flush()?;
    if request.as_file().metadata()?.len() > trk_core::gate::MAX_REQUEST_BYTES {
        return Ok(Err(failure(
            RunnerErrorKind::Protocol,
            "request_limit",
            "gate-v1 request exceeds 128 KiB",
        )));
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
    handler_environment(&mut command, env, scripted);
    interrupt.check()?;
    let authorized = lock.start_checked(&mut command, attempt, deadline, interrupt)?;
    drop(command);
    let mut timed_out = !authorized;
    let status = loop {
        if timed_out {
            break None;
        }
        interrupt.check()?;
        stdout.drain()?;
        stderr.drain()?;
        if stdout.overflow() || stderr.overflow() {
            break None;
        }
        if Instant::now() >= deadline {
            timed_out = true;
            break None;
        }
        let child = lock
            .child
            .as_mut()
            .ok_or_else(|| invalid("authorized gate child missing"))?;
        if let Some(status) = child.try_wait()? {
            break Some(status);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    lock.finish()?;
    stdout.drain()?;
    stderr.drain()?;
    if timed_out {
        return Ok(Err(failure(
            RunnerErrorKind::Execution,
            "timeout",
            "named gate handler exceeded its pinned timeout",
        )));
    }
    if stdout.overflow() || stderr.overflow() {
        return Ok(Err(failure(
            RunnerErrorKind::Protocol,
            "output_limit",
            "named gate handler exceeded the gate-v1 output bounds",
        )));
    }
    if !status
        .as_ref()
        .is_some_and(std::process::ExitStatus::success)
    {
        let secrets = residual_secrets();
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
        return Ok(Err(GateEvidence::RunnerError { error }));
    }
    Ok(Ok(stdout.bytes))
}

fn execute_inner(
    context: &Attempt<'_>,
    attestations: &mut Value,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> std::io::Result<GateEvidence> {
    let Attempt {
        issue,
        accepted,
        gate,
        id: attempt,
        ..
    } = *context;
    // Admission already capped the gate timeout against installation policy.
    let deadline = Instant::now() + Duration::from_millis(gate.schedule.timeout_ms);
    let mut capabilities = json!({});
    if let Some(executor) = gate.handler.get("executor") {
        let output = match invoke(
            context,
            lock,
            executor,
            &json!({}),
            deadline,
            interrupt,
            true,
        )? {
            Ok(output) => output,
            Err(failure) => return Ok(failure),
        };
        match script_result(context, &output) {
            Ok(result) => capabilities["script:observe"] = result,
            Err(message) => {
                return Ok(failure(
                    RunnerErrorKind::Execution,
                    "unverified_script_result",
                    message,
                ));
            }
        }
        if let Err(error) = crate::gates::revalidate(context.env, issue, accepted, gate) {
            return Ok(failure(
                RunnerErrorKind::Execution,
                "handler_revoked",
                &error.to_string(),
            ));
        }
    }
    if let Some(brokers) = gate.handler["brokers"].as_object() {
        let expected = if brokers.is_empty() {
            json!({})
        } else {
            match receipt::bindings(accepted, gate, attempt) {
                Ok(bindings) => bindings,
                Err(error) => {
                    return Ok(failure(
                        RunnerErrorKind::Protocol,
                        "unbound_receipt",
                        &error,
                    ));
                }
            }
        };
        for (capability, broker) in brokers {
            // Revocation is checked immediately before every executor, not just
            // before the whole multi-process attempt.
            if let Err(error) = crate::gates::revalidate(context.env, issue, accepted, gate) {
                return Ok(failure(
                    RunnerErrorKind::Execution,
                    "handler_revoked",
                    &error.to_string(),
                ));
            }
            let output = match invoke(
                context,
                lock,
                broker,
                &json!({}),
                deadline,
                interrupt,
                false,
            )? {
                Ok(output) => output,
                Err(failure) => return Ok(failure),
            };
            let payload = match serde_json::from_slice(&output) {
                Ok(payload) => payload,
                Err(error) => {
                    return Ok(failure(
                        RunnerErrorKind::Protocol,
                        "invalid_attestation",
                        &error.to_string(),
                    ));
                }
            };
            match receipt::attest(payload, &expected) {
                Ok(proof) => capabilities[capability] = proof,
                Err(error) => {
                    return Ok(failure(
                        RunnerErrorKind::Protocol,
                        "invalid_attestation",
                        &error,
                    ));
                }
            }
        }
    }
    let output = match invoke(
        context,
        lock,
        &gate.handler,
        &capabilities,
        deadline,
        interrupt,
        false,
    )? {
        Ok(output) => output,
        Err(failure) => return Ok(failure),
    };
    match GateObservation::from_bytes(&gate.display, &output) {
        Ok(observation) => {
            match receipt::validate(&observation, accepted, gate, attempt, &capabilities) {
                Ok(()) => {
                    *attestations = capabilities;
                    Ok(GateEvidence::Observation { observation })
                }
                Err(error) => Ok(failure(
                    RunnerErrorKind::Protocol,
                    "unverified_completion",
                    &error,
                )),
            }
        }
        Err(error) => Ok(failure(
            RunnerErrorKind::Protocol,
            "invalid_result",
            &error.to_string(),
        )),
    }
}

// Compatibility telemetry for queue JSON and the bounded execution journal.
// These exit values classify observations; they are never handler process exits.
// Evidence and lifecycle decisions must use the durable GateEvidence instead.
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

#[derive(Clone, Copy)]
pub(super) struct Observation<'a> {
    pub env: &'a Env,
    pub issue: &'a Issue,
    pub accepted: &'a AcceptedWait,
    pub pinned: &'a GatedWait,
}

pub(super) fn observe(
    context: Observation<'_>,
    store: &mut trk_core::Store,
    actor: &str,
    lock: &mut Lock<'_>,
    interrupt: &Interrupt,
) -> Result<Option<trk_core::waits::GateResultRecord>> {
    let Observation {
        env,
        issue,
        accepted,
        pinned,
    } = context;
    // A crash after durable observation but before disposition must not execute
    // again. Apply that exact result, subject to current revocation policy.
    if let Some(record) = store.read(None, |c| c.latest_gate_result(&accepted.wait_id))?
        && record.disposition.is_none()
    {
        if crate::gates::revalidate(env, issue, accepted, pinned).is_ok() {
            return store.write(actor, false, |c| {
                if !lock.execution.current(c)? {
                    return Ok(None);
                }
                lock.execution.phase(c, "observed", None)?;
                if pinned.observes_blockers() {
                    return c.admit_blocker_result(&issue.id, &record.result_id);
                }
                Ok(Some(record))
            });
        }
        let attempt = format!("attempt-{}", uuid::Uuid::new_v4());
        return store.write(actor, false, |c| {
            lock.execution.require_current(c)?;
            lock.execution.phase(c, "observed", None)?;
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
    if pinned.observes_blockers() || lock.execution.owner.kind == super::Kind::Resume {
        return Ok(None);
    }
    let reservation = store.write(actor, false, |c| {
        if !lock.execution.current(c)? {
            return Ok(None);
        }
        c.begin_gate_attempt(&issue.id, &accepted.wait_id)
    })?;
    let Some((attempt, started, fresh)) = reservation else {
        return Ok(None);
    };
    let recoverable = (pinned.handler.get("executor").is_some()
        && pinned.handler["recoverable"] == true)
        || pinned.handler["brokers"]
            .as_object()
            .is_some_and(|brokers| {
                !brokers.is_empty() && brokers.values().all(|broker| broker["recoverable"] == true)
            });
    let mut attestations = Value::Null;
    let timer = Instant::now();
    let evidence = if fresh || recoverable {
        execute(
            &Attempt {
                env,
                issue,
                accepted,
                gate: pinned,
                id: &attempt,
                started_at: &started,
                recovery: !fresh,
            },
            &mut attestations,
            lock,
            interrupt,
        )?
    } else {
        failure(
            RunnerErrorKind::Execution,
            "interrupted_attempt",
            "previous runner stopped before durably recording this attempt; it was not executed again",
        )
    };
    let duration_ms = u64::try_from(timer.elapsed().as_millis()).map_err(std::io::Error::other)?;
    store.write(actor, false, |c| {
        if !lock.execution.current(c)? {
            return Ok(None);
        }
        lock.execution.phase(c, "observed", None)?;
        c.record_attested_gate_result(
            &issue.id,
            &accepted.wait_id,
            trk_core::waits::GateAttempt {
                id: &attempt,
                started_at: &started,
                duration_ms: Some(duration_ms),
            },
            evidence,
            attestations,
        )
    })
}

#[cfg(test)]
#[path = "gate_deadline_tests.rs"]
mod deadline_tests;
