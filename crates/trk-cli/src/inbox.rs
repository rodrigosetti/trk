//! The host-only JSON broker. Model tools never receive a general CLI dispatcher.
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use trk_core::error::{Code, Error, Result};
use trk_core::inbox::{
    ExecutionGrant, HostBinding, HostCapabilities, HostQualification, InboxEffect,
};
use trk_core::{Store, StoreOpts, system};

use crate::env::Env;
use crate::render::Out;

const SCRIPT: &str = include_str!("managed-host.mjs");
const MAX_REQUEST: u64 = 2 * 1024 * 1024;

fn refused(message: impl Into<String>) -> Error {
    Error::new(Code::NotPermitted, message)
}

fn explicit_path(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| refused(format!("pi-host requires an explicit absolute {name}")))?;
    Ok(path)
}

/// Read-only qualification, before claiming or creating launch artifacts. Never
/// searches global installations or installs/upgrades packages as a side effect.
pub fn preflight(model: Option<&str>, thinking: Option<&str>) -> Result<()> {
    let mut arguments = vec!["--qualify"];
    if let Some(model) = model {
        arguments.extend(["--model", model]);
    }
    if let Some(thinking) = thinking {
        arguments.extend(["--thinking", thinking]);
    }
    qualify_runtime(&arguments)
}

fn qualify_runtime(arguments: &[&str]) -> Result<()> {
    if std::env::var_os("NODE_OPTIONS").is_some_and(|value| !value.is_empty())
        || std::env::var_os("NODE_PATH").is_some_and(|value| !value.is_empty())
    {
        return Err(refused(
            "pi-host does not support Node preload or alternate module paths",
        ));
    }
    let node = explicit_path("TRK_PI_HOST_NODE")?;
    explicit_path("TRK_PI_HOST_MODULES")?;
    let mut child = Command::new(node)
        .args(["--input-type=module", "--eval", SCRIPT, "--"])
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(status) = child.try_wait()? {
            if status.success() {
                return Ok(());
            }
            let mut detail = String::new();
            if let Some(stderr) = child.stderr.take() {
                stderr.take(8192).read_to_string(&mut detail)?;
            }
            return Err(refused(format!(
                "pi-host runtime qualification failed: {}",
                detail.trim()
            )));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(refused("pi-host runtime qualification timed out"));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The supervisor appends only explicit --model/--thinking options. Prompt text
/// is staged in the durable inbox, never passed on argv or standard input.
pub fn launch_argv(session_dir: &Path, trk_executable: &Path) -> Result<Vec<String>> {
    let node = explicit_path("TRK_PI_HOST_NODE")?;
    if !session_dir.is_absolute() || !trk_executable.is_absolute() {
        return Err(refused(
            "pi-host launch requires absolute session and broker paths",
        ));
    }
    let script = session_dir.join("managed-host.mjs");
    std::fs::create_dir_all(session_dir)?;
    std::fs::write(&script, SCRIPT)?;
    Ok(vec![
        node.to_string_lossy().into_owned(),
        script.to_string_lossy().into_owned(),
        "--broker".into(),
        trk_executable.to_string_lossy().into_owned(),
        "--session-dir".into(),
        session_dir.to_string_lossy().into_owned(),
    ])
}

pub(crate) fn qualification() -> HostQualification {
    static VERSION: LazyLock<String> = LazyLock::new(|| {
        use std::fmt::Write;
        const PREFIX: &str = "pi1.5.2/host-";
        let mut version = String::with_capacity(PREFIX.len() + 64);
        version.push_str(PREFIX);
        for byte in Sha256::digest(SCRIPT.as_bytes()) {
            write!(version, "{byte:02x}").expect("writing to String");
        }
        version
    });
    HostQualification {
        adapter: "pi-host".into(),
        version: VERSION.clone(),
        capabilities: HostCapabilities {
            admission_consumption: true,
            provenance: true,
            pending_revocation: true,
            cancellation_settlement: true,
            restore: true,
            provider_admission: true,
            tools: true,
            mutation_fencing: true,
        },
    }
}

/// Readiness proves this exact local process, not a reusable PID or run label.
pub fn ready(env: &Env, run_id: &str) -> Result<bool> {
    let store = Store::open_read_only(
        &env.db,
        StoreOpts {
            host_qualification: Some(qualification()),
            ..Default::default()
        },
    )?;
    store.read(env.actor.as_deref(), |ctx| ctx.host_route_ready(run_id))
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Register {
        run_id: String,
        instance_id: String,
        conversation: String,
        cwd: String,
    },
    Next {
        run_id: String,
        instance_id: String,
    },
    Ack {
        grant: ExecutionGrant,
    },
    Authorize {
        grant: ExecutionGrant,
    },
    Complete {
        grant: ExecutionGrant,
    },
    Revoke {
        run_id: String,
        instance_id: String,
        reason: String,
    },
    Effect {
        grant: ExecutionGrant,
        action: InboxEffect,
    },
}

impl Request {
    fn identity(&self) -> (&str, &str) {
        match self {
            Self::Register {
                run_id,
                instance_id,
                ..
            }
            | Self::Next {
                run_id,
                instance_id,
            }
            | Self::Revoke {
                run_id,
                instance_id,
                ..
            } => (run_id, instance_id),
            Self::Ack { grant }
            | Self::Authorize { grant }
            | Self::Complete { grant }
            | Self::Effect { grant, .. } => (&grant.run_id, &grant.instance_id),
        }
    }
}

pub fn command(env: &Env) -> Result<Out> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .take(MAX_REQUEST + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_REQUEST {
        return Err(refused("oversized inbox broker request"));
    }
    let request: Request = serde_json::from_slice(&bytes)?;
    let (run_id, instance_id) = request.identity();
    if std::env::var("TRK_RUN_ID").ok().as_deref() != Some(run_id)
        || std::env::var("TRK_ACTOR").ok().as_deref() != Some(env.actor()?)
        || !env.actor()?.starts_with("agent:")
        || uuid::Uuid::parse_str(instance_id).is_err()
    {
        return Err(refused(
            "inbox broker requires its inherited run, actor and host instance",
        ));
    }
    // The parent is the Node host that directly spawned this broker. Neither PID
    // nor kernel birth identity can be supplied in JSON. Core verifies ancestry
    // against the original supervisor and validates every immutable ledger field.
    let observed = system::process_identity(i64::from(unsafe { libc::getppid() }))
        .ok_or_else(|| refused("cannot establish the calling host process identity"))?;
    let mut opts = env.store_opts()?;
    opts.run_authority = None;
    opts.host_qualification = Some(qualification());
    opts.host_process = Some(observed.clone());
    opts.host_instance = Some(instance_id.to_owned());
    if matches!(&request, Request::Register { .. }) {
        qualify_runtime(&["--qualify-runtime"])?;
    }
    let mut store = Store::open(&env.db, opts)?;
    let data = store.write(env.actor()?, false, |ctx| match &request {
        Request::Register {
            run_id,
            instance_id,
            conversation,
            cwd,
        } => {
            let qualified = qualification();
            let binding = HostBinding {
                run_id: run_id.clone(),
                instance_id: instance_id.clone(),
                adapter: qualified.adapter,
                version: qualified.version,
                conversation: conversation.clone(),
                cwd: cwd.clone(),
                host: system::hostname()
                    .ok_or_else(|| refused("host identity unavailable"))?
                    .to_owned(),
                pid: observed.pid,
                birth: observed.birth.clone(),
                capabilities: qualified.capabilities,
            };
            Ok(json!(ctx.host_register(&binding)?))
        }
        Request::Next {
            run_id,
            instance_id,
        } => Ok(json!(ctx.inbox_next(run_id, instance_id)?)),
        Request::Ack { grant } => {
            ctx.inbox_ack(grant)?;
            Ok(json!({"acknowledged": true}))
        }
        Request::Authorize { grant } => {
            ctx.inbox_authorize(grant)?;
            Ok(json!({"authorized": true}))
        }
        Request::Complete { grant } => {
            ctx.inbox_complete(grant)?;
            Ok(json!({"completed": true}))
        }
        Request::Revoke { run_id, reason, .. } => {
            Ok(json!({"revoked": ctx.inbox_revoke(run_id, reason)?}))
        }
        Request::Effect { grant, action } => ctx.inbox_effect(grant, action),
    })?;
    Ok(Out::Data(data))
}
