//! Explicit local Rex admission. Creation requests are never retried: the durable
//! preparation and bootstrap registration, not Rex's short replay cache, fence runs.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use trk_core::Store;
use trk_core::error::{Code, Error, Result};
use trk_core::omp::OmpLaunch;
use trk_core::rex::{RexBinding, RexRun};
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

fn local_endpoint(server: &str) -> Result<()> {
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

    fn preflight(&self) -> Result<(String, String)> {
        let (host, instance) = self.identity()?;
        let window = self.describe("session.new_window")?;
        let session = self.describe("session.create")?;
        check_creation_schemas(&window, &session)?;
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
        Ok((host, instance))
    }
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

fn owned_block(rex: &Rex<'_>, record: &RexRun, block: &str) -> Result<()> {
    if record.block_id.as_deref() != Some(block) || !record.registered {
        return Err(invalid(
            "omp callback does not own the registered Rex block",
        ));
    }
    let session = rex.command(&["session", "inspect", block, "--json"])?;
    if session["session_id"].as_str() != Some(record.session_id.as_str()) {
        return Err(invalid(
            "the owned Rex block is not in its pinned project session",
        ));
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

pub(crate) fn focus(record: &RexRun) -> Result<()> {
    if terminal_presence(record) != Some(true) {
        return Err(
            invalid("cannot verify the pinned Rex terminal for inspection")
                .with_hint("restore access to the pinned server; unknown is not gone"),
        );
    }
    let status = Command::new("rex")
        .args([
            "--server",
            &record.endpoint,
            "--autostart=false",
            "--timeout",
            "10s",
            "focus",
            record.block_id.as_deref().expect("verified block"),
        ])
        .env_remove("REX_SERVER")
        .env_remove("REX_BLOCK")
        .env_remove("REX_CLIENT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()?;
    if !status.success() {
        return Err(invalid(format!("Rex focus failed ({status})")));
    }
    Ok(())
}

pub(crate) fn verify_omp_current(record: &RexRun) -> Result<()> {
    verify_bootstrap(record)?;
    let block = record
        .block_id
        .as_deref()
        .ok_or_else(|| invalid("omp has no owned Rex block"))?;
    owned_block(
        &Rex {
            server: &record.endpoint,
        },
        record,
        block,
    )
}

/// Only an in-process callback plus the pinned server's trusted native restore
/// record may replace an instance. Process names, PIDs and OSC status do not count.
pub(crate) fn verify_omp_registration(
    record: &RexRun,
    previous: Option<&trk_core::omp::OmpBinding>,
    conversation_file: &str,
    extension: &Path,
    block: &str,
) -> Result<String> {
    local_endpoint(&record.endpoint)?;
    let rex = Rex {
        server: &record.endpoint,
    };
    let (host, instance) = rex.identity()?;
    if host != record.host_id {
        return Err(invalid("Rex host identity changed; refusing conversation recovery")
            .with_hint("restore access to the pinned server, or ask the human to release/reopen and launch a tracked replacement"));
    }
    owned_block(&rex, record, block)?;
    if previous.is_none_or(|binding| binding.instance.is_none()) {
        if instance != record.instance_id {
            return Err(invalid(
                "Rex instance changed before initial omp registration",
            ));
        }
        return Ok(instance);
    }
    if instance == record.instance_id {
        return Err(invalid("omp instance replacement requires a new, trusted Rex server restore")
            .with_hint("a prospective resume record is not proof of restore; keep the current instance or restore the original conversation after a server restart"));
    }
    let records = rex.command(&["block", "call", "-b", block, "program_resume_records"])?;
    let extension = extension
        .to_str()
        .ok_or_else(|| invalid("extension path is not UTF-8"))?;
    let trusted = records["records"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|entry| {
            let Some(command) = entry["command"].as_array() else {
                return false;
            };
            let option = |name: &str, value: &str| {
                command
                    .windows(2)
                    .any(|pair| pair[0].as_str() == Some(name) && pair[1].as_str() == Some(value))
            };
            entry["chosen"] == true
                && entry["trusted"] == true
                && entry["cwd"].as_str() == Some(record.cwd.as_str())
                && option("--restore", conversation_file)
                && option("--extension", extension)
        });
    if !trusted {
        return Err(invalid("Rex has no chosen, trusted native restore for the exact omp conversation and extension")
            .with_hint("inspect the owned block and Rex trust rules; shell fallback is inspection-only. Restore the original trusted conversation or ask the human for a tracked replacement"));
    }
    Ok(instance)
}

/// Resolve only a durable full block ID on its attested local server. No context
/// or scope: a moved tab must remain discoverable outside its original session.
fn locate(record: &RexRun) -> Result<Option<String>> {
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
}

fn resolve_block(rex: &Rex<'_>, block: &str) -> Result<Option<String>> {
    let reply = rex.call(
        "target.resolve",
        &json!({"kinds": ["block"], "queries": [block]}),
    )?;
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
            Ok(Some(
                required_id(&result["target"], "session_id", "session")?.to_owned(),
            ))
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
    let session = locate(record)?.ok_or_else(|| invalid("the owned Rex block is gone"))?;
    let block = record.block_id.as_deref().expect("located full block");
    let rex = Rex {
        server: &record.endpoint,
    };
    let uncertain = |error: Error| {
        error.with_hint(
        "Terminal input may have arrived partially or completely; inspect the owned Rex block before retrying. Delivery does not acknowledge an agent turn."
    )
    };
    rex.output(&["send", "-s", &session, "-b", block, "--", text])
        .map_err(uncertain)?;
    rex.output(&["send-key", "-s", &session, "-b", block, "enter"])
        .map_err(uncertain)?;
    Ok(())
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
    let Some(session) = locate(record)? else {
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

fn check_creation_schemas(window: &Value, session: &Value) -> Result<()> {
    for (description, method) in [(window, "session.new_window"), (session, "session.create")] {
        if description["name"] != method || description["invoke"]["method"] != method {
            return Err(invalid(format!(
                "Rex returned the wrong capability description for {method}"
            )));
        }
        check_property(&description["input_schema"], "idempotency_key", "string")?;
    }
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
    check_property(&session["input_schema"], "initial_windows", "array")?;
    check_property(&session["output_schema"], "session_id", "string")
}

fn matching_binding(binding: &RexBinding, server: &str, host: &str, instance: &str) -> Result<()> {
    if binding.endpoint != server || binding.host_id != host || binding.instance_id != instance {
        return Err(invalid(
            "the project's Rex binding belongs to a different endpoint, host, or server instance; reconcile that binding explicitly before launching",
        ));
    }
    Ok(())
}

fn registered(record: &RexRun) -> Option<String> {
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

pub(crate) fn start(
    env: &crate::env::Env,
    store: &mut Store,
    run: &RunRecord,
    server: &str,
    cwd: &Path,
    argv: &[String],
    environment: &BTreeMap<String, String>,
) -> std::result::Result<String, LaunchFailure> {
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
    let (host, instance) = rex
        .preflight()
        .map_err(|error| failure(run, server, None, error, false))?;
    let managed = store
        .read(Some(&run.actor), |ctx| ctx.omp_binding(&run.id))
        .map_err(|error| failure(run, server, None, error, false))?
        .is_some();
    let creator = if managed {
        store.omp_launch(
            &run.actor,
            &run.id,
            OmpLaunch::ReserveRexBinding {
                endpoint: server,
                host_id: &host,
                instance_id: &instance,
            },
        )
    } else {
        store.write(&run.actor, false, |ctx| {
            ctx.rex_reserve_binding(server, &host, &instance, &run.id)
        })
    }
    .map_err(|error| failure(run, server, None, error, false))?;
    let mut binding = store
        .read(Some(&run.actor), |ctx| ctx.rex_binding())
        .map_err(|error| failure(run, server, None, error, creator))?
        .ok_or_else(|| {
            failure(
                run,
                server,
                None,
                invalid("reserved Rex project binding is missing"),
                creator,
            )
        })?;
    matching_binding(&binding, server, &host, &instance)
        .map_err(|error| failure(run, server, binding.session_id.as_deref(), error, false))?;
    if creator {
        let label: String = env
            .root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("trk")
            .chars()
            .take(128)
            .collect();
        let created = rex
            .call(
                "session.create",
                &json!({
                    "idempotency_key": run.id,
                    "label": label,
                    "initial_windows": [],
                }),
            )
            .and_then(|reply| required_id(&reply, "session_id", "session").map(str::to_owned));
        let session = created.map_err(|error| failure(run, server, None,
            invalid(format!("project session creation is unresolved; its pending binding is retained and must be reconciled, not retried: {error}")), true))?;
        if managed {
            store
                .omp_launch(
                    &run.actor,
                    &run.id,
                    OmpLaunch::BindRexSession {
                        session_id: &session,
                    },
                )
                .map(|_| ())
        } else {
            store.write(&run.actor, false, |ctx| {
                ctx.rex_bind_session(&run.id, &session)
            })
        }
        .map_err(|error| failure(run, server, Some(&session), error, true))?;
        binding.session_id = Some(session);
    } else if binding.session_id.is_none() {
        let deadline = Instant::now() + SETTLE;
        while binding.session_id.is_none() && Instant::now() < deadline {
            std::thread::sleep(POLL);
            binding = store
                .read(Some(&run.actor), |ctx| ctx.rex_binding())
                .map_err(|error| failure(run, server, None, error, binding.owner_run == run.id))?
                .ok_or_else(|| {
                    failure(
                        run,
                        server,
                        None,
                        invalid("pending Rex project binding disappeared"),
                        false,
                    )
                })?;
            matching_binding(&binding, server, &host, &instance).map_err(|error| {
                failure(run, server, binding.session_id.as_deref(), error, false)
            })?;
        }
    }
    let session = binding.session_id.as_deref().ok_or_else(|| failure(run, server, None,
        invalid(format!("project Rex session creation is still pending for run {}; reconcile that pending binding; no window was created for this call", binding.owner_run)), binding.owner_run == run.id))?;
    let prepared = if managed {
        store.omp_launch(
            &run.actor,
            &run.id,
            OmpLaunch::PrepareRex {
                binding: &binding,
                cwd,
            },
        )
    } else {
        store.write(&run.actor, false, |ctx| {
            ctx.rex_prepare(&run.id, &binding, cwd)
        })
    }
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
    let mut terminal_env = serde_json::to_value(environment)
        .map_err(|error| failure(run, server, Some(session), error.into(), true))?;
    let variables = terminal_env
        .as_object_mut()
        .expect("BTreeMap serializes as object");
    variables.remove("REX_BLOCK");
    variables.remove("REX_SERVER");
    variables.insert("TRK_RUN_ID".into(), json!(run.id));
    variables.remove("TRK_AUTHORITY_GENERATION");
    let reply = rex
        .call(
            "session.new_window",
            &json!({
                "session_id": session,
                "idempotency_key": run.id,
                "focus": false,
                "layout": {"block": {"flavor": SHELL, "options": {
                    "command": argv,
                    "cwd": cwd,
                    "env": terminal_env,
                    "shell": "none",
                }}},
            }),
        )
        .and_then(|reply| {
            let window = required_id(&reply, "window_id", "window")?;
            let blocks = reply["block_ids"]
                .as_array()
                .filter(|ids| ids.len() == 1)
                .ok_or_else(|| {
                    invalid(
                        "Rex new_window must return exactly one full block ID for the bootstrap",
                    )
                })?;
            let block = blocks[0]
                .as_str()
                .filter(|id| full_id(id, "block"))
                .ok_or_else(|| {
                    invalid("Rex new_window returned a missing or abbreviated block ID")
                })?;
            if managed {
                store.omp_launch(
                    &run.actor,
                    &run.id,
                    OmpLaunch::RecordRexReply {
                        window_id: window,
                        block_id: block,
                    },
                )?;
            } else if store.read(Some(&run.actor), |ctx| ctx.host_managed(&run.id))? {
                store.host_launch_reply(&run.actor, &run.id, window, block)?;
            } else {
                store.write(&run.actor, false, |ctx| {
                    ctx.rex_record_reply(&run.id, window, block)
                })?;
            }
            store.read(Some(&run.actor), |ctx| {
                // Registration can win before a late reply from another block.
                // Return the recorded winner, never the stale RPC address.
                ctx.rex_run(&run.id)?
                    .and_then(|record| record.block_id)
                    .ok_or_else(|| invalid("Rex reply did not establish a recorded block identity"))
            })
        });
    match reply {
        Ok(block) => Ok(block),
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
