//! The durable launch context and live, in-process admission for Rex-hosted omp.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::json;
use trk_core::config::ConfigDir;
use trk_core::error::{Code, Error, Result};
use trk_core::model::ActorId;
use trk_core::omp::OmpBinding;
use trk_core::{Store, StoreOpts};
use uuid::Uuid;

use crate::Global;
use crate::env::{Env, Location};
use crate::render::Out;

const EXTENSION: &str = include_str!("omp-extension.ts");
const PROBE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_JSON: usize = 16 * 1024;
const RECOVERY: &str = "Restore the original omp conversation in its original Rex block with its generated --extension asset. Use the dedicated trk tool for managed commands; restored bash/plain eval is unsupported. Do not override the actor or fall back to a human identity.";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Manifest {
    pub dir: PathBuf,
    pub actor: String,
    pub run_id: String,
    pub conversation_id: String,
    pub cwd: PathBuf,
    pub trk_binary: PathBuf,
    pub user_dir: Option<PathBuf>,
}

pub(crate) struct Prepared {
    pub manifest: Manifest,
    pub argv: Vec<String>,
}

#[derive(Debug, clap::Args)]
pub(crate) struct RegisterArgs {
    #[arg(long)]
    pub context: PathBuf,
    #[arg(long)]
    pub conversation: String,
    #[arg(long)]
    pub file: String,
    #[arg(long)]
    pub cwd: String,
    #[arg(long)]
    pub block: String,
    #[arg(long)]
    pub instance: String,
    #[arg(long)]
    pub socket: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    conversation: String,
    file: String,
    cwd: String,
    block: String,
    instance: String,
    ready: bool,
}

fn refused(message: impl Into<String>) -> Error {
    Error::new(Code::NotPermitted, message).with_hint(RECOVERY)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| refused("omp context paths must be UTF-8"))
}

fn uuid(value: &str, label: &str) -> Result<()> {
    if Uuid::parse_str(value).is_ok_and(|id| id.to_string() == value) {
        Ok(())
    } else {
        Err(refused(format!("{label} must be a canonical UUID")))
    }
}

fn context_path(manifest: &Manifest) -> PathBuf {
    manifest
        .dir
        .join("omp")
        .join(&manifest.run_id)
        .join("context.json")
}

pub(crate) fn extension_path(manifest: &Manifest) -> PathBuf {
    manifest
        .dir
        .join("omp")
        .join(&manifest.run_id)
        .join("extension.ts")
}

fn canonical(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path)
        .map_err(|error| refused(format!("cannot resolve {}: {error}", path.display())))
}

fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let file = File::open(path)?;
    if file.metadata()?.len() > MAX_JSON as u64 {
        return Err(refused("omp context exceeds the size limit"));
    }
    Ok(serde_json::from_reader(file.take(MAX_JSON as u64 + 1))?)
}

pub(crate) fn load(path: &Path) -> Result<Manifest> {
    let manifest: Manifest = read_json(path)?;
    uuid(&manifest.run_id, "run id")?;
    uuid(&manifest.conversation_id, "conversation id")?;
    if !ActorId::parse(&manifest.actor)?.is_agent() {
        return Err(refused("omp context must name an agent actor"));
    }
    if !manifest.dir.is_absolute()
        || canonical(&manifest.dir)? != manifest.dir
        || !manifest.dir.is_dir()
        || !manifest.cwd.is_absolute()
        || canonical(&manifest.cwd)? != manifest.cwd
        || !manifest.cwd.is_dir()
        || !manifest.trk_binary.is_absolute()
        || !manifest.trk_binary.is_file()
        || canonical(&manifest.trk_binary)? != manifest.trk_binary
        || manifest
            .user_dir
            .as_ref()
            .is_some_and(|path| !path.is_absolute())
        || canonical(path)? != context_path(&manifest)
    {
        return Err(refused(
            "omp context has noncanonical or inconsistent paths",
        ));
    }
    Ok(manifest)
}

fn write_once(path: &Path, contents: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.as_file()
        .set_permissions(fs::Permissions::from_mode(0o400))?;
    file.write_all(contents)?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)
        .map_err(|error| Error::Io(error.error))?;
    Ok(())
}

/// Called only for an initial launch. Restore keeps these exact files and argv extension.
pub(crate) fn generate(
    dir: &Path,
    actor: &str,
    run_id: &str,
    cwd: &Path,
    argv: &[String],
    user_dir: Option<&Path>,
) -> Result<Prepared> {
    uuid(run_id, "run id")?;
    if !ActorId::parse(actor)?.is_agent() || argv.first().is_none_or(String::is_empty) {
        return Err(refused("omp launch requires an agent and a nonempty argv"));
    }
    for arg in argv.iter().skip(1).take_while(|arg| arg.as_str() != "--") {
        let flag = arg.split('=').next().unwrap_or(arg);
        if matches!(
            flag,
            "--session-id"
                | "--session"
                | "--resume"
                | "-r"
                | "--restore"
                | "--continue"
                | "-c"
                | "--fork"
                | "--from-claude"
                | "--from-codex"
                | "--cwd"
                | "--no-session"
                | "--no-tools"
                | "--trusted-extension"
                | "--print"
                | "-p"
                | "--mode"
        ) {
            return Err(refused(format!(
                "managed omp launch cannot override {flag}"
            )));
        }
    }
    let dir = canonical(dir)?;
    let cwd = canonical(cwd)?;
    let trk_binary = canonical(&std::env::current_exe()?)?;
    // The configured user directory need not exist yet; preserve its absolute selection.
    let user_dir = user_dir
        .map(|path| -> Result<PathBuf> {
            if path.exists() {
                canonical(path)
            } else if path.is_absolute() {
                Ok(path.to_owned())
            } else {
                Ok(std::env::current_dir()?.join(path))
            }
        })
        .transpose()?;
    let mut manifest = Manifest {
        dir,
        actor: actor.to_owned(),
        run_id: run_id.to_owned(),
        conversation_id: Uuid::new_v4().to_string(),
        cwd,
        trk_binary,
        user_dir,
    };
    let context = context_path(&manifest);
    let extension = extension_path(&manifest);
    let directory = context.parent().unwrap();
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)?;
    if canonical(directory)? != directory {
        return Err(refused(
            "omp launch directory must not be redirected by symlinks",
        ));
    }
    if context.exists() {
        let previous = load(&context)?;
        manifest
            .conversation_id
            .clone_from(&previous.conversation_id);
        if previous != manifest {
            return Err(refused(
                "this run already has a different immutable omp context",
            ));
        }
        manifest = previous;
    } else {
        write_once(&context, &serde_json::to_vec_pretty(&manifest)?)?;
    }
    let source = EXTENSION.replace(
        "\"__TRK_OMP_CONTEXT__\"",
        &serde_json::to_string(text(&context)?)?,
    );
    if extension.exists() {
        if fs::read(&extension)? != source.as_bytes() {
            return Err(refused(
                "this run already has a different immutable omp extension",
            ));
        }
    } else {
        write_once(&extension, source.as_bytes())?;
    }
    let mut launch = Vec::with_capacity(argv.len() + 4);
    launch.push(argv[0].clone());
    launch.extend([
        "--session-id".to_owned(),
        manifest.conversation_id.clone(),
        "--extension".to_owned(),
        text(&extension)?.to_owned(),
    ]);
    launch.extend_from_slice(&argv[1..]);
    Ok(Prepared {
        manifest,
        argv: launch,
    })
}

fn matches_binding(manifest: &Manifest, binding: &OmpBinding) -> Result<()> {
    if binding.run_id != manifest.run_id
        || binding.project != text(&manifest.dir)?
        || binding.conversation != manifest.conversation_id
        || binding.cwd != text(&manifest.cwd)?
    {
        return Err(refused(
            "omp context does not match its durable run binding",
        ));
    }
    Ok(())
}

/// Validate explicit managed context before selecting or opening a writable database.
pub(crate) fn validate_context(
    path: &Path,
    dir: &Path,
    actor: &str,
    instance: &str,
) -> Result<Manifest> {
    uuid(instance, "omp instance")?;
    let manifest = load(path)?;
    if canonical(dir)? != manifest.dir || actor != manifest.actor {
        return Err(refused("--dir/--as contradict the immutable omp context"));
    }
    let store = Store::open_read_only(
        &manifest.dir.join(crate::env::DB_NAME),
        StoreOpts::default(),
    )?;
    let (run, binding) = store.read(Some(actor), |ctx| {
        ctx.verify_omp_authority(&manifest.run_id, instance)?;
        Ok((
            ctx.run_record(&manifest.run_id)?,
            ctx.omp_binding(&manifest.run_id)?,
        ))
    })?;
    let binding = binding.ok_or_else(|| refused("omp has not registered this run"))?;
    matches_binding(&manifest, &binding)?;
    let rex = run
        .rex
        .as_ref()
        .ok_or_else(|| refused("omp run has no pinned Rex binding"))?;
    crate::rex::verify_omp_current(rex)?;
    probe(&binding)?;
    Ok(manifest)
}

pub(crate) fn register(global: &Global, args: &RegisterArgs) -> Result<Out> {
    if global.omp_context.is_some() || global.omp_instance.is_some() {
        return Err(refused(
            "omp registration must not carry managed write flags",
        ));
    }
    let manifest = load(&args.context)?;
    if global.actor.as_deref() != Some(manifest.actor.as_str())
        || global.dir.as_deref().map(canonical).transpose()?.as_ref() != Some(&manifest.dir)
        || args.conversation != manifest.conversation_id
        || args.cwd != text(&manifest.cwd)?
    {
        return Err(refused(
            "omp registration contradicts its immutable launch context",
        ));
    }
    uuid(&args.instance, "omp instance")?;
    if !Path::new(&args.file).is_absolute()
        || !Path::new(&args.file).is_file()
        || canonical(Path::new(&args.file))? != Path::new(&args.file)
    {
        return Err(refused("omp session file must be canonical and persistent"));
    }
    let extension = extension_path(&manifest);
    if !extension.is_file() || canonical(&extension)? != extension {
        return Err(refused(
            "the immutable omp extension is missing or redirected",
        ));
    }
    // Preflight is read-only: a refused callback must not migrate the database,
    // create actors, sweep leases, or otherwise mutate this or another project.
    let db = manifest.dir.join(crate::env::DB_NAME);
    let store = Store::open_read_only(&db, StoreOpts::default())?;
    let (run, previous) = store.read(Some(&manifest.actor), |ctx| {
        Ok((
            ctx.run_record(&manifest.run_id)?,
            ctx.omp_binding(&manifest.run_id)?,
        ))
    })?;
    let previous = previous.ok_or_else(|| refused("omp run was not prepared for registration"))?;
    matches_binding(&manifest, &previous)?;
    if run.actor != manifest.actor || run.ended_at.is_some() {
        return Err(refused(
            "omp registration belongs to another actor or an ended run",
        ));
    }
    if previous
        .file
        .as_deref()
        .is_some_and(|file| file != args.file)
        || previous.block.as_deref() != Some(args.block.as_str())
        || (previous.instance.as_deref() == Some(args.instance.as_str())
            && previous.socket.as_deref() != Some(args.socket.as_str()))
    {
        return Err(refused(
            "omp registration changed its original file, owned block, or current socket",
        ));
    }
    let live = probe_socket(&args.socket)?;
    if live.conversation != args.conversation
        || live.file != args.file
        || live.cwd != args.cwd
        || live.block != args.block
        || live.instance != args.instance
    {
        return Err(refused(
            "omp registration does not match the live in-process probe",
        ));
    }
    let rex = run
        .rex
        .as_ref()
        .ok_or_else(|| refused("omp registration has no Rex run"))?;
    let server_instance = if previous.instance.as_deref() == Some(args.instance.as_str()) {
        crate::rex::verify_omp_current(rex)?;
        rex.instance_id.clone()
    } else {
        crate::rex::verify_omp_registration(
            rex,
            Some(&previous),
            &args.file,
            &extension,
            &args.block,
        )?
    };
    let config = ConfigDir::with_user_dir(&manifest.dir, manifest.user_dir.clone());
    let env = Env::with_config(Location::find(global), global, config)?;
    let heartbeat_ms =
        (env.agent_lease()?.as_secs_f64() * 1000.0 / 3.0).clamp(50.0, 300_000.0) as u64;
    drop(store);
    // Admission is a narrow core transaction, not an ordinary managed write. Do
    // not inherit a supervisor's old instance/generation or renew expired claims.
    let mut store = Store::open(&db, StoreOpts::default())?;
    let binding = if previous
        .instance
        .as_ref()
        .is_some_and(|id| id != &args.instance)
    {
        store.restore_omp(
            &manifest.actor,
            &manifest.run_id,
            &args.conversation,
            &args.file,
            &args.cwd,
            &args.block,
            &server_instance,
            &args.instance,
            &args.socket,
        )?
    } else {
        store.register_omp(
            &manifest.actor,
            &manifest.run_id,
            &args.conversation,
            &args.file,
            &args.cwd,
            &args.block,
            &server_instance,
            &args.instance,
            &args.socket,
        )?
    };
    Ok(Out::Data(
        json!({"binding": binding, "issue_id": run.issue_id, "heartbeat_ms": heartbeat_ms}),
    ))
}

/// A missing, hung, switched, or superseded extension is never ready authority.
pub(crate) fn probe(binding: &OmpBinding) -> Result<()> {
    let socket = binding
        .socket
        .as_deref()
        .ok_or_else(|| refused("omp has no live control socket"))?;
    let live = probe_socket(socket)?;
    if !live.ready
        || live.conversation != binding.conversation
        || live.cwd != binding.cwd
        || Some(live.file.as_str()) != binding.file.as_deref()
        || Some(live.block.as_str()) != binding.block.as_deref()
        || Some(live.instance.as_str()) != binding.instance.as_deref()
    {
        return Err(refused(
            "omp control socket reports an invalid or different conversation binding",
        ));
    }
    Ok(())
}

fn remaining(deadline: Instant) -> Result<Duration> {
    deadline
        .checked_duration_since(Instant::now())
        .filter(|time| !time.is_zero())
        .ok_or_else(|| refused("omp control socket probe timed out"))
}

fn connect(socket: &str, deadline: Instant) -> Result<UnixStream> {
    if !Path::new(socket).is_absolute() || socket.as_bytes().contains(&0) {
        return Err(refused("omp control socket path must be absolute"));
    }
    // SAFETY: zero initializes the sockaddr padding; family/path are set below.
    let mut address: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    if socket.len() >= address.sun_path.len() {
        return Err(refused("omp control socket path is too long"));
    }
    address.sun_family = libc::AF_UNIX as _;
    for (target, byte) in address.sun_path.iter_mut().zip(socket.bytes()) {
        *target = byte as _;
    }
    let length =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + socket.len() + 1) as libc::socklen_t;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd",
        target_os = "dragonfly"
    ))]
    {
        address.sun_len = length as _;
    }
    // SAFETY: socket has no borrowed arguments. Ownership transfers immediately
    // to UnixStream, including every error path after this call.
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stream = unsafe { UnixStream::from_raw_fd(fd) };
    stream.set_nonblocking(true)?;
    // SAFETY: address has the platform layout and remains alive for connect.
    if unsafe { libc::connect(fd, &address as *const _ as *const libc::sockaddr, length) } != 0 {
        let error = std::io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::EINPROGRESS) {
            return Err(error.into());
        }
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLOUT,
            revents: 0,
        };
        loop {
            let timeout = remaining(deadline)?.as_millis().max(1) as i32;
            // SAFETY: poll points to one initialized pollfd for this live socket.
            let result = unsafe { libc::poll(&mut poll, 1, timeout) };
            if result > 0 {
                break;
            }
            if result == 0 {
                return Err(refused("omp control socket connection timed out"));
            }
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::Interrupted {
                return Err(error.into());
            }
        }
        if let Some(error) = stream.take_error()? {
            return Err(error.into());
        }
    }
    // Prevent a concurrently spawned helper from inheriting the probe socket.
    if unsafe { libc::fcntl(stream.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) } == -1 {
        return Err(std::io::Error::last_os_error().into());
    }
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn probe_socket(socket: &str) -> Result<Probe> {
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut stream = connect(socket, deadline)
        .map_err(|error| refused(format!("omp control socket is unavailable: {error}")))?;
    stream.set_write_timeout(Some(remaining(deadline)?))?;
    stream.write_all(b"{\"op\":\"probe\"}\n")?;
    let mut bytes = Vec::with_capacity(512);
    let mut buffer = [0; 1024];
    loop {
        stream.set_read_timeout(Some(remaining(deadline)?))?;
        let count = stream
            .read(&mut buffer)
            .map_err(|error| refused(format!("omp control socket did not answer: {error}")))?;
        if count == 0 {
            return Err(refused("omp control socket closed without an answer"));
        }
        let end = buffer[..count].iter().position(|byte| *byte == b'\n');
        let part = &buffer[..end.unwrap_or(count)];
        if bytes.len() + part.len() > MAX_JSON {
            return Err(refused("omp probe response exceeds the size limit"));
        }
        bytes.extend_from_slice(part);
        if end.is_some() {
            return Ok(serde_json::from_slice(&bytes)?);
        }
    }
}
