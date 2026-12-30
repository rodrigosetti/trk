//! Explicit local Rex admission. Creation requests are never retried: the durable
//! preparation and bootstrap registration, not Rex's short replay cache, fence runs.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::Store;
use trk_core::error::{Code, Error, Result};
use trk_core::rex::{RexRun, RexTarget};
use trk_core::run::RunRecord;

const SHELL: &str = "com.superlogical.terminal.shell";
const SETTLE: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub(crate) struct LaunchFailure {
    pub error: Error,
    pub uncertain: bool,
}

fn failure(
    run: &RunRecord,
    server: &str,
    session: Option<&str>,
    error: Error,
    uncertain: bool,
) -> LaunchFailure {
    let mut error = error
        .with_detail("run_id", run.id.as_str())
        .with_detail("endpoint", server)
        .with_hint(if uncertain {
            "launch may have reached Rex; retain this run and inspect its recorded registration and Rex IDs; do not repeat creation or release its claim blindly"
        } else {
            "fix the explicit local Rex endpoint, installed Rex capabilities, or launch directory before starting a new run"
        });
    if let Some(session) = session {
        error = error.with_detail("session_id", session);
    }
    LaunchFailure { error, uncertain }
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(Code::ConfigInvalid, message)
}

pub(crate) fn local_endpoint(server: &str) -> Result<()> {
    let path = server.strip_prefix("unix://").ok_or_else(|| {
        invalid("Rex requires an explicit local unix:///absolute/path.sock server; remote hosts and implicit selection are unsupported")
    })?;
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.len() == 1
        || path.contains(['?', '#', '\0'])
    {
        return Err(invalid(
            "Rex server must be unix:///absolute/path.sock without a host, query, or fragment",
        ));
    }
    Ok(())
}

fn full_id(value: &str, kind: &str) -> bool {
    let Some((prefix, id)) = value.split_once(':') else {
        return false;
    };
    prefix == kind && id.len() == 36 && uuid::Uuid::parse_str(id).is_ok()
}

fn required_id<'a>(reply: &'a Value, key: &str, kind: &str) -> Result<&'a str> {
    reply[key]
        .as_str()
        .filter(|id| full_id(id, kind))
        .ok_or_else(|| {
            invalid(format!(
                "Rex returned no full {kind}:<uuid> identity in {key}"
            ))
        })
}

struct Rex<'a> {
    server: &'a str,
}

impl Rex<'_> {
    fn output(&self, args: &[&str]) -> Result<std::process::Output> {
        let output = Command::new("rex")
            .args([
                "--server",
                self.server,
                "--autostart=false",
                "--timeout",
                "10s",
            ])
            .args(args)
            .env_remove("REX_SERVER")
            .env_remove("REX_BLOCK")
            .env_remove("REX_CLIENT")
            .stdin(Stdio::null())
            .output()
            .map_err(|error| {
                invalid(format!(
                    "cannot execute rex (install Rex and make it available on PATH): {error}"
                ))
            })?;
        if !output.status.success() {
            return Err(invalid(format!(
                "Rex {} failed ({}): {}",
                args.first().copied().unwrap_or("request"),
                output.status,
                String::from_utf8_lossy(&output.stderr).trim(),
            ))
            .with_detail("rex_exit", output.status.code()));
        }
        Ok(output)
    }

    fn command(&self, args: &[&str]) -> Result<Value> {
        serde_json::from_slice(&self.output(args)?.stdout)
            .map_err(|error| invalid(format!("Rex returned malformed JSON: {error}")))
    }

    fn call(&self, method: &str, args: &Value) -> Result<Value> {
        self.command(&["api", "call", method, &args.to_string()])
    }

    fn describe(&self, method: &str) -> Result<Value> {
        self.command(&["api", "describe", method, "--json"])
    }

    fn identity(&self) -> Result<(String, String)> {
        let identity = self.command(&["whoami", "--json"])?;
        if identity["api_revision"]
            .as_u64()
            .is_none_or(|revision| revision < 31)
        {
            return Err(invalid(
                "Rex API revision 31 or newer is required; upgrade the selected server",
            ));
        }
        if identity["endpoint"].as_str() != Some(self.server)
            || identity["principal"]["kind"] != "peer"
            || identity["principal"]["transport"] != "unix"
        {
            return Err(invalid(
                "Rex did not attest the exact configured endpoint with a local Unix peer principal; admission refused",
            ));
        }
        let host = identity["host_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("Rex whoami did not report host_id"))?;
        let instance = identity["instance_id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| invalid("Rex whoami did not report instance_id"))?;
        Ok((host.to_owned(), instance.to_owned()))
    }

    fn preflight(&self) -> Result<(String, String, bool)> {
        let (host, instance) = self.identity()?;
        let window = self.describe("session.new_window")?;
        check_creation_schema(&window)?;
        let creators = self.call("block_creator.list", &json!({}))?;
        let options = creators["creators"].as_array().into_iter().flatten()
            .filter(|creator| creator["host_id"].as_str() == Some(host.as_str()))
            .flat_map(|creator| creator["flavors"].as_array().into_iter().flatten())
            .find(|flavor| flavor["flavor"] == SHELL)
            .map(|flavor| &flavor["options_schema"])
            .ok_or_else(|| invalid("Rex has no local com.superlogical.terminal.shell creator for the attested host"))?;
        check_property(options, "command", "array")?;
        if !accepts_type(&options["properties"]["command"]["items"], "string") {
            return Err(invalid(
                "Rex terminal command must accept an argv array of strings",
            ));
        }
        check_property(options, "cwd", "string")?;
        check_property(options, "env", "object")?;
        check_property(options, "shell", "string")?;
        if options["properties"]["shell"]["enum"]
            .as_array()
            .is_some_and(|values| !values.iter().any(|value| value == "none"))
        {
            return Err(invalid("Rex terminal does not support shell=none"));
        }
        let label = &window["input_schema"]["properties"]["window_label"];
        let supports_label = accepts_type(label, "string")
            && label["maxLength"].as_u64().is_none_or(|max| max >= 128)
            && label.get("enum").is_none()
            && label.get("pattern").is_none();
        Ok((host, instance, supports_label))
    }
}

/// Read-only local capability qualification; never creates a session or a block.
pub(crate) fn qualify_local(server: &str) -> Result<()> {
    local_endpoint(server)?;
    let rex = Rex { server };
    rex.preflight()?;
    for method in ["target.resolve", "block.event", "block.close"] {
        let description = rex.describe(method)?;
        if description["name"] != method || description["invoke"]["method"] != method {
            return Err(invalid(format!(
                "Rex lacks the qualified {method} operation"
            )));
        }
    }
    Ok(())
}

/// Discover only the local default for a fresh install, not a caller's pane,
/// remote host or contextual server. The returned endpoint is subsequently pinned.
pub(crate) fn discover_local() -> Result<String> {
    let output = Command::new("rex")
        .args(["--autostart=false", "--timeout", "2s", "whoami", "--json"])
        .env_remove("REX_SERVER")
        .env_remove("REX_BLOCK")
        .env_remove("REX_CLIENT")
        .stdin(Stdio::null())
        .output()
        .map_err(|error| {
            invalid(format!(
                "cannot execute rex (install Rex and make it available on PATH): {error}"
            ))
        })?;
    if !output.status.success() {
        return Err(invalid(format!(
            "cannot discover a running local Rex server ({}); start Rex and retry: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    let identity: Value = serde_json::from_slice(&output.stdout)
        .map_err(|error| invalid(format!("Rex returned malformed JSON: {error}")))?;
    let endpoint = identity["endpoint"]
        .as_str()
        .ok_or_else(|| invalid("Rex whoami did not report an endpoint"))?;
    qualify_local(endpoint)?;
    Ok(endpoint.to_owned())
}

/// Re-attest the server before the bootstrap consumes its durable admission.
pub(crate) fn verify_bootstrap(record: &RexRun) -> Result<()> {
    local_endpoint(&record.endpoint)?;
    let (host, instance) = Rex {
        server: &record.endpoint,
    }
    .identity()?;
    if host != record.host_id || instance != record.instance_id {
        return Err(invalid("Rex server identity changed after launch preparation; bootstrap admission refused")
            .with_detail("run_id", record.run_id.as_str())
            .with_detail("endpoint", record.endpoint.as_str())
            .with_detail("session_id", record.session_id.as_str())
            .with_hint("retain the run and reconcile its pinned Rex server identity; do not repeat window creation"));
    }
    Ok(())
}

/// A terminal is observable independently of any running harness or claim.
pub(crate) fn terminal_presence(record: &RexRun) -> Option<bool> {
    local_endpoint(&record.endpoint).ok()?;
    let rex = Rex {
        server: &record.endpoint,
    };
    let (host, _) = rex.identity().ok()?;
    if host != record.host_id {
        return None;
    }
    let block = record
        .block_id
        .as_deref()
        .filter(|id| full_id(id, "block"))?;
    resolve_block(&rex, block)
        .ok()
        .map(|session| session.is_some())
}

/// Activity only. The caller must first attest this run's terminal presence.
pub(crate) fn harness_activity(record: &RexRun, harness: &str) -> Option<String> {
    let block = record.block_id.as_deref()?;
    let reply = Rex {
        server: &record.endpoint,
    }
    .command(&["block", "call", "--block", block, "program_status"])
    .ok()?;
    let records = reply["records"].as_array()?;
    let mut roots = records.iter().filter(|record| record.get("id").is_none());
    let root = roots.next()?;
    if roots.next().is_some() || root["app"].as_str() != Some(harness) {
        return None;
    }
    match root["state"].as_str()? {
        state @ ("idle" | "working" | "blocked" | "done" | "error") => Some(state.into()),
        _ => None,
    }
}

pub(crate) fn focus(record: &RexRun) -> Result<()> {
    local_endpoint(&record.endpoint)?;
    let rex = Rex {
        server: &record.endpoint,
    };
    let (host, _) = rex.identity()?;
    if host != record.host_id {
        return Err(invalid(
            "Rex server host changed; cannot inspect the pinned terminal",
        ));
    }
    let block = record
        .block_id
        .as_deref()
        .filter(|id| full_id(id, "block"))
        .ok_or_else(|| invalid("Rex run has no proven full block identity"))?;
    let (session, window) =
        resolve_block(&rex, block)?.ok_or_else(|| invalid("the pinned Rex terminal is gone"))?;
    // Resolve the invoking pane, never the destination issue's session. A pane
    // viewed by several apps cannot identify which device requested focus.
    let client = attach_client(&rex)?;
    rex.output(&["focus", block])?;
    let mut args = Vec::new();
    if let Some(client) = client.as_deref() {
        args.extend(["--client", client]);
    }
    let session_arg = format!("session_id={session}");
    let window_arg = format!("window_id={window}");
    args.extend(["do", "session.select", &session_arg, &window_arg]);
    rex.output(&args).map_err(|error| {
        error.with_hint("open Rex.app and enable Remote Control; if several apps are connected, set REX_CLIENT to the intended client from `rex client ls` and retry")
    })?;
    Ok(())
}

fn attach_client(rex: &Rex<'_>) -> Result<Option<String>> {
    if let Some(client) = std::env::var("REX_CLIENT").ok().filter(|s| !s.is_empty()) {
        return Ok(Some(client));
    }
    let reply = rex.call("client.list", &json!({"kinds": ["app"]}))?;
    let clients = match &reply["clients"] {
        Value::Array(clients) => clients.as_slice(),
        Value::Null => &[],
        _ => return Err(invalid("Rex returned an uncertain app client list")),
    };
    let apps: Vec<_> = clients
        .iter()
        .filter(|client| client["info"]["kind"] == "app" && client["connection_state"] != "lost")
        .filter_map(|client| {
            Some((
                client["client_id"].as_str()?,
                client["info"]["label"].as_str(),
            ))
        })
        .collect();
    if apps.len() <= 1 {
        // Preserve Rex's single-app selection and no-app diagnostic.
        return Ok(apps.first().map(|(id, _)| (*id).to_owned()));
    }
    if let Some(block) = std::env::var("REX_BLOCK")
        .ok()
        .filter(|id| full_id(id, "block"))
        && let Ok(size) = rex.command(&["block", "call", "--block", &block, "size"])
        && let Some(owner) = size["owner"].as_str()
        && apps.iter().any(|(id, _)| *id == owner)
        && let Some(desired) = size["desired"].as_array()
        && !desired.iter().any(|viewer| {
            viewer["client_id"] != owner && apps.iter().any(|(id, _)| *id == viewer["client_id"])
        })
    {
        return Ok(Some(owner.to_owned()));
    }
    let choices = apps
        .iter()
        .map(|&(id, label)| match label {
            Some(label) => format!("{label}: {id}"),
            None => id.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(", ");
    Err(invalid(format!("multiple Rex apps; caller is ambiguous: {choices}"))
        .with_hint("set REX_CLIENT to the intended client ID before running attach; list clients with `rex client ls`"))
}

/// Resolve only a durable full block ID on its attested local server. No context
/// or scope: a moved tab must remain discoverable outside its original session.
fn locate(record: &RexRun) -> Result<Option<(String, &str)>> {
    let block = record
        .block_id
        .as_deref()
        .filter(|id| full_id(id, "block"))
        .ok_or_else(|| invalid("Rex run has no proven full block identity"))?;
    verify_bootstrap(record)?;
    resolve_block(
        &Rex {
            server: &record.endpoint,
        },
        block,
    )
    .map(|target| target.map(|(session, _)| (session, block)))
}

fn resolve_block(rex: &Rex<'_>, block: &str) -> Result<Option<(String, String)>> {
    let reply = rex.call(
        "target.resolve",
        &json!({"kinds": ["block"], "queries": [block]}),
    )?;
    resolved_block(&reply, block)
}

pub(crate) fn resolved_block(reply: &Value, block: &str) -> Result<Option<(String, String)>> {
    let results = reply["results"]
        .as_array()
        .filter(|results| results.len() == 1)
        .ok_or_else(|| invalid("Rex returned uncertain block resolution"))?;
    let result = &results[0];
    if result["query"].as_str() != Some(block) {
        return Err(invalid("Rex resolved a different block query"));
    }
    match result["status"].as_str() {
        Some("not_found") => Ok(None),
        Some("resolved")
            if result["target"]["kind"] == "block"
                && result["target"]["block_id"].as_str() == Some(block) =>
        {
            Ok(Some((
                required_id(&result["target"], "session_id", "session")?.to_owned(),
                required_id(&result["target"], "window_id", "window")?.to_owned(),
            )))
        }
        _ => Err(invalid("Rex block resolution is uncertain")),
    }
}

pub(crate) fn alive(record: &RexRun) -> Option<bool> {
    locate(record).ok().map(|session| session.is_some())
}

/// Legacy terminal delivery only: neither acknowledgement nor mutation fencing.
/// Do not retry input after an uncertain response: it may already have arrived.
pub(crate) fn send(record: &RexRun, text: &str) -> Result<()> {
    if !record.registered {
        return Err(invalid("Rex run has no registered terminal consumer"));
    }
    let (session, block) = locate(record)?.ok_or_else(|| invalid("the owned Rex block is gone"))?;
    let rex = Rex {
        server: &record.endpoint,
    };
    let uncertain = |error: Error| {
        error.with_hint(
        "Terminal input may have arrived partially or completely; inspect the owned Rex block before retrying. Delivery does not acknowledge an agent turn."
    )
    };
    // Raw typing triggers native paste-burst heuristics that can swallow Enter.
    // Let Rex deliver an explicit paste instead of guessing a settling delay.
    rex.call("block.event", &paste_request(&session, block, text))
        .map_err(uncertain)?;
    rex.output(&["send-key", "-s", &session, "-b", block, "enter"])
        .map_err(uncertain)?;
    Ok(())
}

pub(crate) fn paste_request(session: &str, block: &str, text: &str) -> Value {
    json!({
        "session_id": session,
        "block_id": block,
        "event": {"type": "paste", "payload": {"text": text}},
    })
}

pub(crate) fn close(
    record: &RexRun,
    protected: &[String],
    dry_run: bool,
) -> Result<crate::gc::Resource> {
    use crate::gc::Resource;
    let Some(block) = record.block_id.as_deref() else {
        return Ok(Resource::new(
            "skipped",
            "Rex run has no proven block identity",
        ));
    };
    if std::env::var("REX_BLOCK").ok().as_deref() == Some(block)
        || protected.iter().any(|id| id == block)
    {
        return Ok(Resource::new(
            "skipped",
            "Rex block belongs to the caller or a protected session",
        ));
    }
    let Some((session, _)) = locate(record)? else {
        return Ok(Resource::new("absent", "Rex owned block is already gone"));
    };
    if !dry_run {
        let reply = Rex {
            server: &record.endpoint,
        }
        .call(
            "block.close",
            &json!({"session_id": session, "block_id": block}),
        )?;
        if reply["block_id"].as_str() != Some(block) {
            return Err(invalid("Rex did not confirm closing the owned block"));
        }
    }
    Ok(Resource::new(
        "removed",
        format!(
            "{} Rex block {block}",
            if dry_run { "would remove" } else { "removed" },
        ),
    ))
}

fn accepts_type(schema: &Value, expected: &str) -> bool {
    schema["type"].as_str() == Some(expected)
        || schema["type"]
            .as_array()
            .is_some_and(|types| types.iter().any(|value| value.as_str() == Some(expected)))
}

fn check_property(schema: &Value, property: &str, kind: &str) -> Result<()> {
    if !accepts_type(&schema["properties"][property], kind) {
        return Err(invalid(format!(
            "Rex capability schema lacks {property} of type {kind}; API revision 31 launch capabilities are required"
        )));
    }
    Ok(())
}

fn check_creation_schema(window: &Value) -> Result<()> {
    let method = "session.new_window";
    if window["name"] != method || window["invoke"]["method"] != method {
        return Err(invalid(format!(
            "Rex returned the wrong capability description for {method}"
        )));
    }
    check_property(&window["input_schema"], "idempotency_key", "string")?;
    let input = &window["input_schema"];
    check_property(input, "session_id", "string")?;
    check_property(input, "focus", "boolean")?;
    check_property(input, "layout", "object")?;
    let output = &window["output_schema"];
    check_property(output, "window_id", "string")?;
    check_property(output, "block_ids", "array")?;
    if !accepts_type(&output["properties"]["block_ids"]["items"], "string")
        || !["window_id", "block_ids"].iter().all(|field| {
            output["required"]
                .as_array()
                .is_some_and(|required| required.iter().any(|value| value.as_str() == Some(*field)))
        })
    {
        return Err(invalid(
            "Rex new_window must return window_id and full block_ids",
        ));
    }
    Ok(())
}

fn invoking_session(rex: &Rex<'_>) -> Result<String> {
    let block = std::env::var("REX_BLOCK")
        .ok()
        .filter(|block| full_id(block, "block"))
        .ok_or_else(|| {
            invalid("Rex launch requires the invoking pane's full REX_BLOCK; run from an existing Rex terminal")
        })?;
    resolve_block(rex, &block)?
        .map(|(session, _)| session)
        .ok_or_else(|| {
            invalid("the invoking Rex pane no longer exists on the configured endpoint; launch from a live Rex terminal")
        })
}

fn worker_destination_error(name: &str, reason: impl std::fmt::Display) -> Error {
    invalid(format!(
        "worker '{name}' Rex destination refused: {reason}; ask a human to `trk worker destination {name} --rebind` from a live Rex pane on the configured server"
    ))
}

/// Resolve a full session identity, never a label, contextual pane or first match.
fn validate_destination(
    rex: &Rex<'_>,
    target: &RexTarget,
    host: &str,
    instance: &str,
) -> Result<()> {
    if target.endpoint != rex.server
        || target.host_id != host
        || target.instance_id != instance
        || !full_id(&target.session_id, "session")
    {
        return Err(invalid(
            "configured endpoint or attested server identity no longer matches the binding",
        ));
    }
    let reply = rex.call(
        "target.resolve",
        &json!({
            "kinds": ["session"], "queries": [&target.session_id],
        }),
    )?;
    let result = reply["results"]
        .as_array()
        .filter(|results| results.len() == 1)
        .and_then(|results| results.first())
        .ok_or_else(|| invalid("bound Rex session resolution is uncertain"))?;
    if result["query"].as_str() != Some(target.session_id.as_str())
        || result["status"] != "resolved"
        || result["target"]["kind"] != "session"
        || result["target"]["session_id"].as_str() != Some(target.session_id.as_str())
    {
        return Err(invalid(
            "bound Rex session is missing or its exact identity could not be verified",
        ));
    }
    Ok(())
}

/// Validate a human's explicit worker binding without consulting a caller pane.
pub(crate) fn explicit_destination(server: &str, session: Option<&str>) -> Result<RexTarget> {
    let session = session
        .filter(|value| full_id(value, "session"))
        .ok_or_else(|| {
            trk_core::error::bad_args("Rex requires a full session:<uuid> session_id")
        })?;
    local_endpoint(server)?;
    let rex = Rex { server };
    let (host_id, instance_id) = rex.identity()?;
    let target = RexTarget {
        endpoint: server.to_owned(),
        host_id,
        instance_id,
        session_id: session.to_owned(),
    };
    validate_destination(&rex, &target, &target.host_id, &target.instance_id)?;
    Ok(target)
}

const INDEPENDENT_SESSION: &str = "trk-independent";

fn checkout_basename(root: &str) -> Option<&str> {
    Path::new(root).file_name()?.to_str()
}

pub(crate) fn project_session_name(
    ctx: &trk_core::store::Ctx<'_>,
    repository: Option<&trk_core::repository::Repository>,
) -> Result<String> {
    let Some(repo) = repository else {
        return Ok(INDEPENDENT_SESSION.into());
    };
    let name = checkout_basename(&repo.checkout.primary_root)
        .filter(|name| {
            !name.is_empty()
                && name.trim() == *name
                && name.chars().count() <= 128
                && !name.chars().any(char::is_control)
        })
        .ok_or_else(|| invalid("the primary checkout folder is not a valid Rex session name"))?;
    if name == INDEPENDENT_SESSION
        || ctx.repositories()?.iter().any(|other| {
            other.id != repo.id && checkout_basename(&other.checkout.primary_root) == Some(name)
        })
    {
        return Err(Error::new(
            Code::AmbiguousReference,
            format!("Rex session name {name:?} is shared by multiple projects or reserved"),
        ));
    }
    Ok(name.to_owned())
}

#[derive(Debug, Clone, serde::Serialize)]
pub(crate) struct ProjectSession {
    pub name: String,
    endpoint: String,
    host_id: String,
    instance_id: String,
    session_id: Option<String>,
}

impl ProjectSession {
    pub(crate) fn decision(&self) -> &'static str {
        if self.session_id.is_some() {
            "reuse"
        } else {
            "create"
        }
    }
}

fn exact_session(rex: &Rex<'_>, name: &str) -> Result<Option<String>> {
    let reply = rex.call("session.list", &json!({}))?;
    let sessions = match reply.get("sessions") {
        Some(Value::Null) => return Ok(None),
        Some(Value::Array(sessions)) => sessions,
        _ => return Err(invalid("Rex returned no session list")),
    };
    let mut matched = None;
    for session in sessions {
        let label = session["label"]
            .as_str()
            .ok_or_else(|| invalid("Rex session list entry has no label"))?;
        if label == name {
            if matched.is_some() {
                return Err(Error::new(
                    Code::AmbiguousReference,
                    format!("more than one Rex session is named {name:?}; make the labels unique"),
                ));
            }
            matched = Some(required_id(session, "session_id", "session")?.to_owned());
        }
    }
    Ok(matched)
}

/// Attest the configured server and exact label without consulting a caller pane.
pub(crate) fn project_session(server: &str, name: String) -> Result<ProjectSession> {
    local_endpoint(server)?;
    let rex = Rex { server };
    let (host_id, instance_id) = rex.identity()?;
    let session_id = exact_session(&rex, &name)?;
    Ok(ProjectSession {
        name,
        endpoint: server.to_owned(),
        host_id,
        instance_id,
        session_id,
    })
}

fn project_target(
    rex: &Rex<'_>,
    plan: &ProjectSession,
    host: &str,
    instance: &str,
) -> Result<RexTarget> {
    let stale = || {
        Error::new(
            Code::StaleIssue,
            "Rex destination changed; review a fresh preview",
        )
    };
    if rex.server != plan.endpoint
        || host != plan.host_id
        || instance != plan.instance_id
        || exact_session(rex, &plan.name)? != plan.session_id
    {
        return Err(stale());
    }
    let session_id = if let Some(id) = &plan.session_id {
        id.clone()
    } else {
        let create = rex.describe("session.create")?;
        if create["name"] != "session.create" || create["invoke"]["method"] != "session.create" {
            return Err(invalid("Rex lacks the qualified session.create operation"));
        }
        check_property(&create["input_schema"], "label", "string")?;
        check_property(&create["input_schema"], "idempotency_key", "string")?;
        check_property(&create["output_schema"], "session_id", "string")?;
        // A name-scoped key also covers concurrent admissions and lost replies.
        // No bootstrap runs until the new full session ID is pinned.
        let mut key = "trk-project:".to_owned();
        data_encoding::HEXLOWER.encode_append(&Sha256::digest(plan.name.as_bytes()), &mut key);
        let reply = rex.call(
            "session.create",
            &json!({
                "label": plan.name,
                "idempotency_key": key,
            }),
        )?;
        let id = required_id(&reply, "session_id", "session")?;
        let (new_host, new_instance) = rex.identity()?;
        if new_host != host
            || new_instance != instance
            || exact_session(rex, &plan.name)?.as_deref() != Some(id)
        {
            return Err(stale());
        }
        id.to_owned()
    };
    let target = RexTarget {
        endpoint: rex.server.to_owned(),
        host_id: host.to_owned(),
        instance_id: instance.to_owned(),
        session_id,
    };
    validate_destination(rex, &target, host, instance)?;
    Ok(target)
}

pub(crate) fn validate_worker_destination(server: &str, target: &RexTarget) -> Result<()> {
    local_endpoint(server)?;
    if target.endpoint != server {
        return Err(invalid(
            "configured endpoint no longer matches the worker binding",
        ));
    }
    let rex = Rex { server };
    let (host, instance) = rex.identity()?;
    validate_destination(&rex, target, &host, &instance)
}

pub(crate) fn profile_key(
    env: &crate::env::Env,
    repository: Option<&str>,
    launcher: &crate::launcher::Launcher,
) -> Result<String> {
    let name = launcher
        .name
        .as_deref()
        .ok_or_else(|| invalid("selected Rex profile has no name"))?;
    let owner = repository.filter(|_| crate::launcher::repository_profile(env, name));
    Ok(trk_core::worker_scope::key(owner, name))
}

fn check_binding(
    name: &str,
    destination: &trk_core::rex::WorkerDestination,
    profile: &str,
) -> Result<()> {
    if destination.launcher.as_deref() != Some(profile) {
        return Err(worker_destination_error(
            name,
            "missing or mismatched launcher profile identity",
        ));
    }
    Ok(())
}

/// Called only by human worker control, not supervisor startup or dispatch.
/// Existing bindings are re-attested without consulting the invoking pane.
pub(crate) fn bind_worker(
    env: &crate::env::Env,
    store: &mut Store,
    actor: &str,
    name: &str,
    launcher: &crate::launcher::Launcher,
    rebind: bool,
) -> Result<trk_core::rex::WorkerDestination> {
    if !matches!(
        trk_core::model::ActorId::parse(actor)?,
        trk_core::model::ActorId::Human { .. }
    ) {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human may bind a worker Rex destination",
        ));
    }
    let server = launcher.profile.server.as_deref().ok_or_else(|| {
        Error::new(
            Code::ConfigInvalid,
            "Rex launcher requires an explicit server",
        )
    })?;
    let profile = profile_key(env, trk_core::worker_scope::split(name)?.0, launcher)?;
    let bind = || -> Result<RexTarget> {
        if !rebind
            && let Some(target) = store.read(Some(actor), |ctx| ctx.worker_rex_destination(name))?
        {
            check_binding(name, &target, &profile)?;
            validate_worker_destination(server, &target.target)?;
            return Ok(target.target);
        }
        local_endpoint(server)?;
        let rex = Rex { server };
        let (host_id, instance_id) = rex.identity()?;
        let target = RexTarget {
            endpoint: server.to_owned(),
            host_id,
            instance_id,
            session_id: invoking_session(&rex)?,
        };
        validate_destination(&rex, &target, &target.host_id, &target.instance_id)?;
        Ok(target)
    };
    let target = bind().map_err(|error| worker_destination_error(name, error))?;
    let target = trk_core::rex::WorkerDestination {
        launcher: Some(profile),
        target,
    };
    store.write(actor, false, |ctx| {
        ctx.set_worker_rex_destination(name, &target)
    })?;
    Ok(target)
}

pub(crate) fn registered(record: &RexRun) -> Option<String> {
    record
        .block_id
        .as_deref()
        .filter(|id| record.registered && full_id(id, "block"))
        .map(str::to_owned)
}

fn recover(store: &Store, run: &RunRecord) -> Result<Option<String>> {
    let deadline = Instant::now() + SETTLE;
    loop {
        if let Some(record) = store.read(Some(&run.actor), |ctx| ctx.rex_run(&run.id))?
            && let Some(block) = registered(&record)
        {
            return Ok(Some(block));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        std::thread::sleep(POLL);
    }
}

fn window_label(id: &str, title: &str) -> String {
    id.chars()
        .chain(" · ".chars())
        .chain(title.chars().filter_map(|ch| match ch {
            '\u{061c}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2066}'..='\u{2069}' => None,
            ch if ch.is_control() || ch.is_whitespace() => Some(' '),
            ch => Some(ch),
        }))
        .take(128)
        .collect()
}

fn terminal_env<'a>(
    environment: &'a BTreeMap<String, String>,
    run_id: &'a str,
) -> BTreeMap<&'a str, &'a str> {
    let mut vars: BTreeMap<_, _> = environment
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "REX_BLOCK"
                    | "REX_SERVER"
                    | "TRK_AUTHORITY_GENERATION"
                    | crate::server::drain::CONTINUATION_ENV
                    | crate::server::drain::STOP_ANCESTRY_ENV
            )
        })
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    vars.insert("TRK_RUN_ID", run_id);
    vars
}

pub(crate) fn window_request(
    session: &str,
    run_id: &str,
    cwd: &str,
    argv: &[String],
    environment: &BTreeMap<String, String>,
    label: Option<(&str, &str)>,
) -> Value {
    let mut request = json!({
        "session_id": session,
        "idempotency_key": run_id,
        "focus": false,
        "layout": {"block": {"flavor": SHELL, "options": {
            "command": argv,
            "cwd": cwd,
            "env": terminal_env(environment, run_id),
            "shell": "none",
        }}},
    });
    if let Some((issue, title)) = label {
        request["window_label"] = json!(window_label(issue, title));
    }
    request
}

pub(crate) fn start(
    env: &crate::env::Env,
    store: &mut Store,
    run: &RunRecord,
    launcher: &crate::launcher::Launcher,
    cwd: &Path,
    argv: &[String],
    environment: &BTreeMap<String, String>,
) -> std::result::Result<String, LaunchFailure> {
    let server = launcher.profile.server.as_deref().unwrap_or_default();
    let existing = store
        .read(Some(&run.actor), |ctx| ctx.rex_run(&run.id))
        .map_err(|error| failure(run, server, None, error, true))?;
    let before = |error| failure(run, server, None, error, existing.is_some());
    local_endpoint(server).map_err(before)?;
    let cwd = cwd.canonicalize().map_err(|error| {
        before(invalid(format!(
            "cannot canonicalize Rex launch cwd: {error}"
        )))
    })?;
    if !cwd.is_dir() {
        return Err(before(invalid(
            "Rex launch cwd must be an existing directory",
        )));
    }
    let cwd = cwd
        .to_str()
        .ok_or_else(|| before(invalid("Rex launch cwd must be valid UTF-8")))?;
    if let Some(existing) = existing {
        if existing.endpoint == server
            && existing.cwd == cwd
            && let Some(block) = registered(&existing)
        {
            return Ok(block);
        }
        return Err(failure(
            run,
            server,
            Some(&existing.session_id),
            invalid("this run already has a Rex launch preparation; creation will not be repeated"),
            true,
        ));
    }
    if argv.is_empty() || argv[0].is_empty() {
        return Err(failure(
            run,
            server,
            None,
            invalid("Rex requires a nonempty bootstrap argv"),
            false,
        ));
    }
    let rex = Rex { server };
    let bound = run
        .worker
        .as_deref()
        .filter(|_| launcher.project_session.is_none() && launcher.replacement_target.is_none())
        .map(|name| {
            let destination = store
                .read(Some(&run.actor), |ctx| ctx.worker_rex_destination(name))?
                .ok_or_else(|| worker_destination_error(name, "no durable destination is bound"))?;
            check_binding(
                name,
                &destination,
                &profile_key(env, run.repository_id.as_deref(), launcher)?,
            )?;
            if destination.target.endpoint != server {
                return Err(worker_destination_error(
                    name,
                    "configured endpoint no longer matches the binding",
                ));
            }
            Ok::<_, Error>(destination.target)
        })
        .transpose()
        .map_err(|error| failure(run, server, None, error, false))?;
    let worker_error = |error: Error| {
        let error = match (run.worker.as_deref(), &launcher.project_session) {
            (Some(name), None) => worker_destination_error(name, error),
            _ => error,
        };
        failure(run, server, None, error, false)
    };
    let (host, instance, supports_label) = rex.preflight().map_err(worker_error)?;
    let caller;
    let target = if let Some(plan) = &launcher.project_session {
        caller = project_target(&rex, plan, &host, &instance).map_err(worker_error)?;
        &caller
    } else if let Some(target) = launcher.replacement_target.as_ref().or(bound.as_ref()) {
        validate_destination(&rex, target, &host, &instance).map_err(worker_error)?;
        target
    } else {
        caller = RexTarget {
            endpoint: server.to_owned(),
            host_id: host,
            instance_id: instance,
            session_id: invoking_session(&rex).map_err(worker_error)?,
        };
        &caller
    };
    let session = target.session_id.as_str();
    let prepared = store
        .write(&run.actor, false, |ctx| {
            ctx.rex_prepare(&run.id, target, cwd)
        })
        .map_err(|error| failure(run, server, Some(session), error, true))?;
    if !prepared {
        return recover(store, run)
            .map_err(|error| failure(run, server, Some(session), error, true))?
            .ok_or_else(|| {
                failure(
                    run,
                    server,
                    Some(session),
                    invalid("this run was already prepared; no second Rex window request was sent"),
                    true,
                )
            });
    }
    // Presentation is optional; never retry creation to repair metadata.
    let issue = supports_label
        .then(|| {
            store
                .read(Some(&run.actor), |ctx| ctx.issue(&run.issue_id))
                .ok()
        })
        .flatten();
    let request = window_request(
        session,
        run.id.as_str(),
        cwd,
        argv,
        environment,
        issue
            .as_ref()
            .map(|issue| (run.issue_id.as_str(), issue.title.as_str())),
    );
    let reply = rex.call("session.new_window", &request).and_then(|reply| {
        let window = required_id(&reply, "window_id", "window")?;
        let blocks = reply["block_ids"]
            .as_array()
            .filter(|ids| ids.len() == 1)
            .ok_or_else(|| {
                invalid("Rex new_window must return exactly one full block ID for the bootstrap")
            })?;
        let block = blocks[0]
            .as_str()
            .filter(|id| full_id(id, "block"))
            .ok_or_else(|| invalid("Rex new_window returned a missing or abbreviated block ID"))?;
        store.write(&run.actor, false, |ctx| {
            ctx.rex_record_reply(&run.id, window, block)
        })
    });
    match reply {
        Ok(()) => recover(store, run)
            .map_err(|error| failure(run, server, Some(session), error, true))?
            .ok_or_else(|| {
                failure(
                    run,
                    server,
                    Some(session),
                    invalid("Rex window was created but bootstrap registration is unconfirmed"),
                    true,
                )
            }),
        Err(error) => match recover(store, run) {
            Ok(Some(block)) => Ok(block),
            Ok(None) => Err(failure(run, server, Some(session), error, true)),
            Err(recovery) => Err(failure(
                run,
                server,
                Some(session),
                invalid(format!(
                    "{error}; could not read bootstrap registration: {recovery}"
                )),
                true,
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_remote_or_implicit_endpoints() {
        for endpoint in [
            "",
            "local",
            "ssh://host",
            "tcp://127.0.0.1:1234",
            "unix://host/path",
            "unix:relative",
            "unix:////host/path",
            "unix:///tmp/rex.sock?remote=1",
        ] {
            assert!(local_endpoint(endpoint).is_err(), "{endpoint}");
        }
        assert!(local_endpoint("unix:///tmp/rex.sock").is_ok());
        assert!(local_endpoint("unix:///tmp/Application%20Support/rex.sock").is_ok());
    }

    #[test]
    fn refuses_abbreviated_or_wrong_kind_reply_ids() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        assert!(full_id(&format!("block:{id}"), "block"));
        for bad in [
            id,
            "block:456789abcdef",
            "block:0123456789abcdef0123456789abcdef",
            "window:01234567-89ab-cdef-0123-456789abcdef",
        ] {
            assert!(!full_id(bad, "block"), "{bad}");
        }
    }
}
