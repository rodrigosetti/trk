//! An optional read-only operation on a trusted completion handler. A resolution
//! supplies identity and input defaults only, never a gate result or receipt.
use std::collections::BTreeMap;
use std::io::{Read, Seek};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process_group};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use trk_core::adoption::WorkTarget;
use trk_core::gate::sanitize_text;
use trk_core::{Error, Result};

use super::{
    DiscoveredGate, Env, GateHandler, GateParameter, admission_error, gate_definition, pin_handler,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Resolution {
    pub branch: String,
    pub base: String,
    pub source_repository: String,
    pub destination_repository: String,
    pub provider: Value,
    pub target: Option<WorkTarget>,
    pub head_oid: Option<String>,
    pub link_host: Option<String>,
    #[serde(skip)]
    pub digest: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    reason: String,
    message: String,
    hint: Option<String>,
    #[serde(default)]
    details: Map<String, Value>,
}

impl Refusal {
    fn error(self) -> Error {
        let reason = sanitize_text(&self.reason);
        let mut error = admission_error(format!("{reason}: {}", sanitize_text(&self.message)))
            .with_detail("reason", reason);
        if let Some(hint) = self.hint {
            error = error.with_hint(sanitize_text(&hint));
        }
        for (key, value) in self.details {
            if !matches!(
                key.as_str(),
                "code" | "reason" | "message" | "hint" | "issue"
            ) {
                error = error.with_detail(&key, value);
            }
        }
        error
    }
}

fn valid(text: &str) -> bool {
    !text.trim().is_empty()
        && text.len() <= 4096
        && !text.contains(char::is_control)
        && sanitize_text(text) == text
}

fn parse(bytes: &[u8], gate: &DiscoveredGate) -> Result<Resolution> {
    let malformed = || admission_error("invalid resolve-v1 identity or response");
    let mut response = trk_core::gate::strict_json(bytes).map_err(|_| malformed())?;
    if response
        .as_object_mut()
        .and_then(|object| object.remove("protocol"))
        .as_ref()
        .and_then(Value::as_str)
        != Some("resolve-v1")
    {
        return Err(malformed());
    }
    if let Some(error) = response.get_mut("error") {
        return Err(Refusal::deserialize(error.take())
            .map_err(|_| malformed())?
            .error());
    }
    let mut resolution = Resolution::deserialize(response).map_err(|_| malformed())?;
    if !valid(&resolution.source_repository)
        || !valid(&resolution.destination_repository)
        || !valid(&resolution.branch)
        || !valid(&resolution.base)
        || !resolution.provider.is_object()
        || resolution
            .link_host
            .as_ref()
            .is_some_and(|host| !gate.display.link_hosts.contains(host))
        || resolution.head_oid.as_ref().is_some_and(|oid| {
            !matches!(oid.len(), 40 | 64) || !oid.bytes().all(|b| b.is_ascii_hexdigit())
        })
    {
        return Err(malformed());
    }
    if let Some(target) = &mut resolution.target {
        if ![&target.id, &target.reference, &target.label, &target.state]
            .into_iter()
            .all(|v| valid(v))
        {
            return Err(malformed());
        }
        // A target binds only a subset of the gate inputs. Canonicalize those
        // fields before either publishing a binding or comparing a fresh read.
        for (key, value) in &mut target.inputs {
            let (_, parameter) = gate
                .parameters
                .iter()
                .find(|(name, _)| name.as_str() == key)
                .ok_or_else(malformed)?;
            if matches!(parameter, GateParameter::Script { .. }) {
                return Err(malformed());
            }
            *value = parameter
                .validate_value(&format!("inputs.{key}"), value.take())
                .map_err(admission_error)?;
        }
    }
    Ok(resolution)
}

pub(crate) fn adopt(env: &Env, gate: &DiscoveredGate, mut request: Value) -> Result<Resolution> {
    if !enabled(gate) {
        let branch = request["branch"].as_str().ok_or_else(|| {
            admission_error("this landing has no target resolver")
                .with_detail("reason", "INCOMPATIBLE_POLICY")
                .with_hint("Select an existing local branch using --branch NAME --base BASE.")
        })?;
        let repository = request["repository_id"]
            .as_str()
            .ok_or_else(|| admission_error("no selected repository"))?;
        return Ok(Resolution {
            branch: branch.into(),
            base: request["base"].as_str().unwrap_or_default().into(),
            source_repository: repository.into(),
            destination_repository: repository.into(),
            provider: Value::Null,
            target: None,
            head_oid: None,
            link_host: None,
            digest: None,
        });
    }
    // Embedded artifacts must not leave a cache entry on a read-only preview.
    let temp = tempfile::tempdir()?;
    let definition = gate_definition(env, gate)?;
    let handler = pin_handler(definition, gate, temp.path(), true)?;
    request["inputs"] = json!({});
    request["operation"] = json!("adopt");
    request["head_oid"] = Value::Null;
    let result = resolve(env, gate, &handler, request)?;
    if pin_handler(definition, gate, temp.path(), false)? != handler {
        return Err(admission_error("resolver changed during adoption"));
    }
    Ok(result)
}

/// Re-read the selected executable without executing it. Embedded assets
/// are pinned in a private directory, just as in read-only adoption.
pub(crate) fn recheck_pin(env: &Env, gate: &DiscoveredGate, expected: Option<&str>) -> Result<()> {
    if !enabled(gate) && expected.is_none() {
        return Ok(());
    }
    let temp = tempfile::tempdir()?;
    let handler = pin_handler(gate_definition(env, gate)?, gate, temp.path(), true)?;
    if !enabled(gate) || handler["pin"]["sha256"].as_str() != expected {
        return Err(admission_error(
            "adopted resolver changed; restore the bound executable",
        ));
    }
    Ok(())
}

pub(super) fn admit(
    env: &Env,
    gate: &DiscoveredGate,
    handler: &Value,
    context: &mut Value,
    inputs: &BTreeMap<String, Value>,
) -> Result<Option<String>> {
    let binding = &context["work_binding"];
    let resolved = resolve(
        env,
        gate,
        handler,
        json!({
            "operation":"admit", "issue":context["issue"],
            "primary_worktree":context["primary_worktree"], "worktree":context["worktree"],
            "branch":context["branch"], "base":context["base"], "head_oid":context["head_oid"],
            "reference":binding["target"]["reference"], "inputs":inputs, "work_binding":binding,
        }),
    )?;
    let target = json!(resolved.target);
    let expected = &binding["target"];
    if resolved.branch != context["branch"]
        || resolved.base != context["base"]
        || !binding.is_null()
            && (binding["provider"] != resolved.provider
                || binding["source_repository"] != resolved.source_repository
                || binding["destination_repository"] != resolved.destination_repository)
        || !expected.is_null()
            && ["id", "reference", "inputs"]
                .iter()
                .any(|key| expected[*key] != target[*key])
        || resolved
            .target
            .as_ref()
            .is_some_and(|t| t.inputs.iter().any(|(k, v)| inputs.get(k) != Some(v)))
    {
        return Err(admission_error(
            "resolution differs from the bound destination, source or inputs; no wait created",
        )
        .with_detail("reason", "TARGET_IDENTITY_MISMATCH")
        .with_hint("Inspect the adopted binding and preview again with the matching target."));
    }
    context["provider"] = resolved.provider;
    context["target"] = target;
    context["source_repository"] = resolved.source_repository.into();
    context["destination_repository"] = resolved.destination_repository.into();
    Ok(resolved.link_host)
}

pub(super) fn enabled(gate: &DiscoveredGate) -> bool {
    matches!(
        gate.handler,
        GateHandler::Executable {
            resolver: Some(_),
            ..
        }
    )
}

fn resolve(
    env: &Env,
    gate: &DiscoveredGate,
    handler: &Value,
    mut request: Value,
) -> Result<Resolution> {
    let GateHandler::Executable {
        resolver: Some(resolver),
        context,
        ..
    } = &gate.handler
    else {
        return Err(admission_error("no resolver configured"));
    };
    let digest = handler["pin"]["sha256"]
        .as_str()
        .ok_or_else(|| admission_error("resolver has no executable pin"))?;
    if let Some(expected) = request["work_binding"]["resolver_digest"].as_str()
        && expected != digest
    {
        return Err(admission_error(
            "adopted resolver changed; restore the bound executable",
        ));
    }
    request["protocol"] = json!("resolve-v1");
    request["link_hosts"] = json!(gate.display.link_hosts);
    request["context"] = json!(context);
    if let Some(policy) = &gate.completion_policy {
        request["completion_policy"] = json!(policy);
    }
    let timeout = [gate.timeout.as_deref(), Some(&env.user.check.timeout)]
        .into_iter()
        .flatten()
        .try_fold(Duration::from_secs(15), |limit, text| {
            let duration =
                trk_core::config_v2::gates::parse_duration(text).map_err(admission_error)?;
            Ok::<_, Error>(limit.min(Duration::try_from(duration).map_err(admission_error)?))
        })?;
    let output = invoke(handler, &resolver.args, &request, timeout)
        .map_err(|e| admission_error(format!("read-only resolver failed: {e}")))?;
    let mut result = parse(&output, gate)?;
    result.digest = Some(digest.to_owned());
    Ok(result)
}

// A file for stdin avoids a blocked writer when a handler never reads its input.
// Discard stderr: provider clients may print credentials there.
fn invoke(
    handler: &Value,
    suffix: &[String],
    request: &Value,
    timeout: Duration,
) -> std::io::Result<Vec<u8>> {
    let mut input = tempfile::tempfile()?;
    serde_json::to_writer(&mut input, request)?;
    if input.stream_position()? > trk_core::gate::MAX_REQUEST_BYTES {
        return Err(std::io::Error::other("oversized resolver request"));
    }
    input.rewind()?;
    let mut argv = handler["argv"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
    let mut command = Command::new(
        argv.next()
            .ok_or_else(|| std::io::Error::other("missing resolver command"))?,
    );
    let (mut reader, writer) = UnixStream::pair()?;
    reader.set_nonblocking(true)?;
    crate::env::clear_git_context(&mut command)
        .args(argv)
        .args(suffix)
        .current_dir(
            handler["cwd"]
                .as_str()
                .ok_or_else(|| std::io::Error::other("missing resolver cwd"))?,
        )
        .stdin(input)
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .process_group(0);
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("TRK_") {
            command.env_remove(name);
        }
    }
    let mut child = command.spawn()?;
    drop(command);
    let result = (|| {
        let deadline = Instant::now() + timeout;
        let mut bytes = Vec::new();
        let mut response = Read::by_ref(&mut reader).take(64 * 1024);
        while Instant::now() < deadline {
            match response.read_to_end(&mut bytes) {
                Ok(_) if response.limit() == 0 => {
                    return Err(std::io::Error::other("oversized resolver response"));
                }
                Ok(_) => {
                    if let Some(status) = child.try_wait()? {
                        if status.success() {
                            return Ok(bytes);
                        }
                        return Err(std::io::Error::other(format!(
                            "resolver exited with {status}"
                        )));
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => (),
                Err(e) => return Err(e),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(std::io::ErrorKind::TimedOut.into())
    })();
    // A descendant may still own stdout after the group leader exits.
    if result.is_err() {
        let _ = kill_process_group(Pid::from_child(&child), Signal::KILL);
        let _ = child.wait();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn timeout_stops_descendant_holding_stdout_after_leader_exit() -> std::io::Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let dir = tempfile::tempdir()?;
        let script = r"
import os, socket, sys, time
sock = socket.create_connection(('127.0.0.1', int(sys.argv[1])))
if os.fork() == 0:
    time.sleep(10)
os._exit(0)
";
        let handler = json!({
            "cwd":dir.path(),
            "argv":["python3","-c",script,listener.local_addr()?.port().to_string()]
        });
        let result = invoke(&handler, &[], &Value::Null, Duration::from_secs(1));
        assert!(result.is_err_and(|e| e.kind() == std::io::ErrorKind::TimedOut));
        let (mut socket, _) = listener.accept()?;
        socket.set_nonblocking(false)?;
        socket.set_read_timeout(Some(Duration::from_secs(2)))?;
        assert_eq!(socket.read(&mut [0])?, 0);
        Ok(())
    }
}
