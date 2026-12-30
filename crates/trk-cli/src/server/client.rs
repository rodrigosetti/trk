//! Private HTTP control plane. Never follow redirects, print peer-supplied
//! diagnostics, or send a control request to a replacement instance.
use std::fs::{self, TryLockError};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use trk_core::context::TrackerHome;
use trk_core::{Code, Error, Result};
use uuid::Uuid;

use super::{Mode, auth::Pairing, socket};
use crate::env::Env;

pub(crate) mod tracking;

pub(super) const PROTOCOL: u32 = 4;
const TIMEOUT: Duration = Duration::from_secs(5);
const STOP_POLL: Duration = Duration::from_millis(150);
const STOP_UPDATE: Duration = Duration::from_secs(2);
const RECOVERY: &str = "Use the binary that started this home to run `trk server stop` (or stop the foreground server with Ctrl-C). Once safe, run `trk server start` with the new binary and same TRK_HOME. Local startup, even from a read or dashboard, resumes enabled workers and queue gates including merges. For Tailscale restart `trk dashboard --tailscale` instead.";

pub(super) fn incompatible(reason: &str) -> Error {
    Error::new(
        Code::InvalidState,
        format!("incompatible trk server: {reason}"),
    )
    .with_hint(RECOVERY)
}

pub(super) fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = fs::metadata(path)?;
    Ok((meta.dev(), meta.ino()))
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Hello {
    binary: String,
    protocol: u32,
    installation: String,
    storage: u32,
    console: u8,
    home: (u64, u64),
    pub(super) database: (u64, u64),
    user: Option<String>,
    pub instance: String,
    pub origin: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) shutdown: Option<super::drain::Progress>,
}

#[derive(Clone, Copy)]
enum IdentityCheck<'a> {
    Configured(&'a Env),
    Status,
    Stop,
}

impl Hello {
    pub(super) fn new(env: &Env, mode: Mode) -> Result<Self> {
        let home = &env.loc.home;
        Ok(Self {
            binary: env!("TRK_VERSION").into(),
            protocol: PROTOCOL,
            installation: crate::env::HOME_FORMAT.trim_end().into(),
            storage: trk_core::store::schema_version(),
            console: mode.console_version(),
            home: identity(&home.dir)?,
            database: identity(&home.db)?,
            user: env.user.user.email.clone(),
            instance: Uuid::new_v4().to_string(),
            origin: String::new(),
            shutdown: None,
        })
    }

    fn check(&self, home: &TrackerHome, mode: Mode, check: IdentityCheck<'_>) -> Result<()> {
        if self.protocol != PROTOCOL || self.console != mode.console_version() {
            return Err(incompatible("protocol or console generation differs"));
        }
        if self.binary != env!("TRK_VERSION") {
            return Err(incompatible("binary version differs"));
        }
        if self.installation != crate::env::HOME_FORMAT.trim_end()
            || self.home != identity(&home.dir)?
        {
            return Err(incompatible("installation version or home differs"));
        }
        if self.storage != trk_core::store::schema_version() {
            return Err(incompatible("storage version differs"));
        }
        // Stop must remain possible after a storage failure. Status checks
        // the database but does not authorize access as the configured user.
        if !matches!(check, IdentityCheck::Stop) && self.database != identity(&home.db)? {
            return Err(incompatible("database replaced"));
        }
        if let IdentityCheck::Configured(env) = check
            && self.user != env.user.user.email
        {
            return Err(incompatible("configured user changed"));
        }
        if Uuid::try_parse(&self.instance).is_err() || !mode.valid_origin(&self.origin) {
            return Err(incompatible("invalid instance or origin"));
        }
        Ok(())
    }
}

// Close-delimited HTTP/1.0 on the validated home socket.
fn request<T: DeserializeOwned>(
    stream: UnixStream,
    route: &'static str,
    instance: Option<&str>,
) -> Result<T> {
    exchange(stream, route, instance, &[], None, None, None).map_err(Error::from)
}

enum ExchangeError {
    Io {
        route: &'static str,
        operation: &'static str,
        kind: ErrorKind,
    },
    Protocol(Error),
}

impl ExchangeError {
    fn lost_stop_receipt(&self) -> bool {
        self.disconnected()
            || matches!(
                self,
                Self::Io {
                    operation: "read",
                    kind: ErrorKind::TimedOut | ErrorKind::WouldBlock,
                    ..
                }
            )
    }

    fn disconnected(&self) -> bool {
        matches!(
            self,
            Self::Io {
                kind: ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
                    | ErrorKind::NotConnected,
                ..
            }
        )
    }
}

impl From<Error> for ExchangeError {
    fn from(error: Error) -> Self {
        Self::Protocol(error)
    }
}

impl From<ExchangeError> for Error {
    fn from(error: ExchangeError) -> Self {
        let disconnected = error.disconnected();
        match error {
            ExchangeError::Protocol(error) => error,
            ExchangeError::Io {
                route,
                operation,
                kind,
            } => {
                // Unix socket read/write timeouts may arrive as EAGAIN.
                let message = if kind == ErrorKind::TimedOut
                    || (kind == ErrorKind::WouldBlock && matches!(operation, "read" | "write"))
                {
                    "tracker connection timed out"
                } else if disconnected {
                    "lost connection to the tracking service"
                } else {
                    "tracking service connection failed"
                };
                Error::new(Code::Busy, format!("{message} ({operation} /api/v1/{route}: {kind:?})"))
                    .with_detail("route", route)
                    .with_detail("operation", operation)
                    .with_detail("io_kind", format!("{kind:?}"))
                    .with_hint("Check `trk server status` and `trk server logs`; inspect the issue and history before repeating a write.")
            }
        }
    }
}

fn exchange<T: DeserializeOwned>(
    mut stream: UnixStream,
    route: &'static str,
    instance: Option<&str>,
    body: &[u8],
    token: Option<&str>,
    key: Option<Uuid>,
    continuation: Option<Uuid>,
) -> std::result::Result<T, ExchangeError> {
    let io = |operation, kind| ExchangeError::Io {
        route,
        operation,
        kind,
    };
    let stop = matches!(route, "server/stop" | "server/stop/force");
    let timeout = if stop {
        // The reservation fence can delay acknowledgement after the state
        // changes. Switch to observing progress instead of blocking on it.
        STOP_UPDATE
    } else if token.is_some() {
        // Runtime requests include bounded dashboard waits up to five minutes.
        Duration::from_secs(315)
    } else {
        TIMEOUT
    };
    let deadline = Instant::now() + timeout;
    // Set both options before sending. Darwin can reject setsockopt once
    // the peer has closed, even when the complete response is buffered.
    stream
        .set_write_timeout(Some(TIMEOUT))
        .and_then(|()| stream.set_read_timeout(Some(timeout)))
        .map_err(|error| io("configure", error.kind()))?;
    (|| -> std::io::Result<()> {
        let method = if instance.is_some() { "POST" } else { "GET" };
        write!(
            stream,
            "{method} /api/v1/{route} HTTP/1.0\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        )?;
        if let Some(id) = instance {
            write!(stream, "If-Match: \"{id}\"\r\n")?;
        }
        if let Some(token) = token {
            write!(stream, "Authorization: Bearer {token}\r\n")?;
        }
        if let Some(key) = key {
            write!(stream, "Idempotency-Key: {key}\r\n")?;
        }
        if let Some(continuation) = continuation {
            write!(stream, "{}: {continuation}\r\n", super::drain::CONTINUATION_HEADER)?;
        }
        stream.write_all(b"\r\n")?;
        stream.write_all(body)
    })()
    .map_err(|error| io("write", error.kind()))?;
    let mut buf = Vec::new();
    let mut chunk = [0; 8192];
    let invalid = || incompatible("unexpected or obsolete private API response").into();
    loop {
        if Instant::now() >= deadline {
            return Err(io("read", ErrorKind::TimedOut));
        }
        if token.is_none() && buf.len() >= chunk.len() {
            return Err(invalid());
        }
        let n = stream
            .read(&mut chunk)
            .map_err(|error| io("read", error.kind()))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else {
        return Err(io("read", ErrorKind::UnexpectedEof));
    };
    if stop && buf.starts_with(b"HTTP/1.0 409 ") {
        return Err(Error::new(
            Code::Busy,
            "an admitted task cannot stop the server that is waiting for it",
        )
        .with_hint("Use `trk server stop` from another terminal.")
        .into());
    }
    if buf.starts_with(b"HTTP/1.0 503 ") {
        let draining = buf[..end].split(|byte| *byte == b'\n').any(|line| {
            let mut fields = line.splitn(2, |byte| *byte == b':');
            fields.next().is_some_and(|name| {
                name.eq_ignore_ascii_case(super::drain::DRAINING_HEADER.as_bytes())
            }) && fields
                .next()
                .is_some_and(|value| value.trim_ascii() == b"1")
        });
        return Err(if draining {
            busy_draining()
        } else {
            Error::new(Code::Busy, "tracking service temporarily unavailable")
        }
        .into());
    }
    if !buf.starts_with(b"HTTP/1.0 200 ") {
        return Err(invalid());
    }
    serde_json::from_slice(&buf[end + 4..]).map_err(|e| {
        if e.is_eof() {
            io("read", ErrorKind::UnexpectedEof)
        } else {
            invalid()
        }
    })
}

fn continuation_from_env() -> Option<Uuid> {
    std::env::var(super::drain::CONTINUATION_ENV)
        .ok()
        .and_then(|token| Uuid::try_parse(&token).ok())
}

pub(super) fn busy_draining() -> Error {
    Error::new(Code::Busy, "tracking service is not accepting requests")
        .with_hint("Check `trk server status`; wait for shutdown before retrying. A later read can restart the server.")
}

fn pause(deadline: Instant) -> Result<()> {
    if Instant::now() >= deadline {
        return Err(Error::new(Code::Busy, "server transition did not finish; ownership uncertain")
            .with_hint("Inspect `trk server status` and `trk server logs`; do not signal a PID or remove the socket."));
    }
    std::thread::sleep(Duration::from_millis(20));
    Ok(())
}

fn startup_failed() -> Error {
    Error::new(Code::InvalidState, "background server exited during startup")
        .with_hint("Inspect `trk server logs`; run `trk server run` in a private terminal to diagnose startup.")
}

fn check_startup_disconnect(
    child: Option<&mut Child>,
    dir: &Path,
    deadline: Instant,
) -> Result<()> {
    let Some(child) = child else {
        return Ok(());
    };
    // A listening socket is not readiness. Cleanup can close the socket
    // before the launched process exits; require its exit and no other owner
    // before replacing the original error. Do not reconnect after a disconnect.
    loop {
        if child.try_wait()?.is_some() {
            return if socket::locked(dir)? {
                Ok(())
            } else {
                Err(startup_failed())
            };
        }
        if pause(deadline).is_err() {
            return Ok(());
        }
    }
}

fn launch(home: &TrackerHome) -> Result<Child> {
    let mut cmd = Command::new(std::env::current_exe()?);
    crate::env::clear_git_context(&mut cmd);
    for key in super::CALLER_VARS {
        cmd.env_remove(key);
    }
    cmd.args(["server", "run"])
        .current_dir(&home.dir)
        .env("TRK_HOME", &home.dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[allow(unsafe_code, reason = "std has no safe pre-exec session detach hook")]
    // SAFETY: setsid is async-signal-safe. The detached owner must survive
    // the command's terminal and process group, without inheriting its pipes.
    unsafe {
        cmd.pre_exec(|| {
            rustix::process::setsid()
                .map(|_| ())
                .map_err(std::io::Error::from)
        });
    }
    Ok(cmd.spawn()?)
}

pub(super) struct Client {
    dir: std::path::PathBuf,
    pub hello: Hello,
    // Serialize demand start/pairing with initial stop negotiation only.
    transition: Option<fs::File>,
}

impl Client {
    pub(super) fn ensure(env: &Env, mode: Mode) -> Result<Self> {
        Self::discover(
            &env.loc.home,
            mode,
            IdentityCheck::Configured(env),
            mode == Mode::Local,
        )?
        .ok_or_else(|| incompatible("foreground owner exited"))
    }

    pub(super) fn status(env: &Env) -> Result<Option<Self>> {
        Self::discover(
            &env.loc.home,
            Mode::Local,
            IdentityCheck::Configured(env),
            false,
        )
    }

    pub(super) fn inspect(home: &TrackerHome) -> Result<Option<Self>> {
        Self::discover(home, Mode::Local, IdentityCheck::Status, false)
    }

    fn discover(
        home: &TrackerHome,
        mode: Mode,
        check: IdentityCheck<'_>,
        start: bool,
    ) -> Result<Option<Self>> {
        Self::discover_with(home, mode, check, start, launch)
    }

    fn discover_with(
        home: &TrackerHome,
        mode: Mode,
        check: IdentityCheck<'_>,
        start: bool,
        launch: impl Fn(&TrackerHome) -> Result<Child>,
    ) -> Result<Option<Self>> {
        let dir = match socket::directory(&home.dir, mode, start) {
            Err(e) if !start && e.kind() == ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let deadline = Instant::now() + TIMEOUT;
        let transition = if start || matches!(check, IdentityCheck::Stop) {
            let file = socket::private_file(&dir.join("start.lock"), true)?;
            loop {
                let lock = if start {
                    file.try_lock()
                } else {
                    file.try_lock_shared()
                };
                match lock {
                    Ok(()) => break Some(file),
                    Err(TryLockError::WouldBlock) => pause(deadline)?,
                    Err(TryLockError::Error(e)) => return Err(e.into()),
                }
            }
        } else {
            None
        };
        let mut child: Option<Child> = None;
        loop {
            match socket::connect(&dir) {
                Ok(stream) => {
                    if !socket::locked(&dir)? {
                        check_startup_disconnect(child.as_mut(), &dir, deadline)?;
                        return Err(incompatible("socket without an owner lock"));
                    }
                    let hello: Hello = match exchange(stream, "server", None, &[], None, None, None)
                    {
                        Ok(hello) => hello,
                        Err(error) => {
                            if matches!(check, IdentityCheck::Stop)
                                && !start
                                && error.lost_stop_receipt()
                            {
                                // Discovery was read-only and never established an
                                // instance. Only observe retirement; a later hello
                                // could name a replacement we must not stop.
                                let deadline = Instant::now() + TIMEOUT;
                                while socket::locked(&dir)? {
                                    pause(deadline)?;
                                }
                                return Ok(None);
                            }
                            if error.disconnected() {
                                if !start && !socket::locked(&dir)? {
                                    return Ok(None);
                                }
                                check_startup_disconnect(child.as_mut(), &dir, deadline)?;
                            }
                            return Err(error.into());
                        }
                    };
                    hello.check(home, mode, check)?;
                    if start && hello.shutdown.is_some() {
                        return Err(busy_draining());
                    }
                    return Ok(Some(Self {
                        dir,
                        hello,
                        transition,
                    }));
                }
                Err(e)
                    if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) => {}
                Err(e) => return Err(e.into()),
            }
            if let Some(child) = &mut child {
                if child.try_wait()?.is_some() && !socket::locked(&dir)? {
                    return Err(startup_failed());
                }
            } else if !socket::locked(&dir)? {
                if !start {
                    return Ok(None);
                }
                child = Some(launch(home)?);
            }
            pause(deadline)?;
        }
    }

    pub(super) fn pairing(&self) -> Result<Pairing> {
        let pairing: Pairing = request(
            socket::connect(&self.dir)?,
            "bootstrap",
            Some(&self.hello.instance),
        )?;
        if pairing.origin != self.hello.origin || pairing.console != self.hello.console {
            return Err(incompatible("pairing owner changed"));
        }
        Ok(pairing)
    }

    pub(super) fn stop(home: &TrackerHome, force: bool, show_progress: bool) -> Result<()> {
        let Some(mut client) = Self::discover(home, Mode::Local, IdentityCheck::Stop, false)?
        else {
            return Ok(());
        };
        let id = &client.hello.instance;
        let route = if force {
            "server/stop/force"
        } else {
            "server/stop"
        };
        let continuation = super::drain::stop_ancestry().or_else(continuation_from_env);
        let started = Instant::now();
        let mut unconfirmed = match socket::connect(&client.dir) {
            Ok(stream) => {
                match exchange::<String>(stream, route, Some(id), &[], None, None, continuation) {
                    Ok(receipt) if receipt == *id => None,
                    Ok(_) => return Err(incompatible("shutdown owner changed")),
                    Err(e) if e.lost_stop_receipt() => Some(Error::from(e)),
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) if closing(&e) => Some(e.into()),
            Err(e) => return Err(e.into()),
        };
        client.transition = None;

        let mut last_seen = Instant::now();
        let mut last_update = started;
        let mut previous = None;
        loop {
            if !socket::locked(&client.dir)? {
                return Ok(());
            }
            let hello: Option<Hello> = match socket::connect(&client.dir) {
                Ok(stream) => match exchange(stream, "server", None, &[], None, None, None) {
                    Ok(hello) => Some(hello),
                    Err(e) if e.lost_stop_receipt() => None,
                    Err(e) => return Err(e.into()),
                },
                Err(e) if closing(&e) => None,
                Err(e) => return Err(e.into()),
            };
            if let Some(hello) = hello {
                if hello.instance != *id {
                    return Err(Error::new(Code::Busy, "server instance changed during shutdown")
                        .with_hint("No stop request was sent to the replacement. Inspect `trk server status`."));
                }
                last_seen = Instant::now();
                if hello.shutdown.as_ref().is_some_and(|p| !force || p.force) {
                    unconfirmed = None;
                }
                if show_progress && let Some(progress) = hello.shutdown {
                    let changed = previous.as_ref() != Some(&progress);
                    if changed || last_update.elapsed() >= STOP_UPDATE {
                        let mut stderr = std::io::stderr().lock();
                        if previous.is_none() && !progress.force {
                            let _ = writeln!(
                                stderr,
                                "To interrupt server-owned gates, run `trk server stop --force` in another terminal."
                            );
                        }
                        let phase = if progress.force {
                            "Interrupting server checks"
                        } else if changed {
                            "Draining server"
                        } else {
                            "Still waiting for server drain"
                        };
                        let _ = writeln!(
                            stderr,
                            "{phase} ({}s): {progress}",
                            started.elapsed().as_secs()
                        );
                        last_update = Instant::now();
                        previous = Some(progress);
                    }
                }
            }
            if started.elapsed() >= TIMEOUT
                && let Some(error) = unconfirmed.take()
            {
                // A lost acknowledgement may simply race another stop. Bound
                // observation of retirement; do not send a second request.
                return Err(error);
            }
            if last_seen.elapsed() >= TIMEOUT {
                // Bound loss of private control, not the duration of a drain.
                pause(last_seen + TIMEOUT)?;
            }
            std::thread::sleep(STOP_POLL);
        }
    }
}

fn closing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        ErrorKind::NotFound | ErrorKind::ConnectionRefused
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn shutdown_hello_fits_control_transport_with_six_hundred_gates() {
        let drain = super::super::Drain::new();
        drain.stop(false);
        for padding in ["", &"\t".repeat(120)] {
            drain.set_gates(Some(
                (0..600)
                    .map(|id| format!("{id:05} (running){padding}"))
                    .collect(),
            ));
            let hello = Hello {
                binary: env!("TRK_VERSION").into(),
                protocol: PROTOCOL,
                installation: crate::env::HOME_FORMAT.trim_end().into(),
                storage: trk_core::store::schema_version(),
                console: Mode::Local.console_version(),
                home: (1, 2),
                database: (1, 3),
                user: Some("owner@example.org".into()),
                instance: Uuid::new_v4().to_string(),
                origin: "http://127.0.0.1:8080".into(),
                shutdown: Some(drain.progress()),
            };
            let (client, mut owner) = UnixStream::pair().unwrap();
            let body = serde_json::to_string(&hello).unwrap();
            write!(owner, "HTTP/1.0 200 OK\r\n\r\n{body}").unwrap();
            owner.shutdown(std::net::Shutdown::Write).unwrap();
            let progress = request::<Hello>(client, "server", None)
                .unwrap()
                .shutdown
                .unwrap();
            assert_eq!(progress.gate_count, Some(600));
            let details = progress.gates.as_ref().unwrap();
            assert!((1..600).contains(&details.len()));
            let shown = progress.to_string();
            assert!(
                shown.contains("600 active gate(s): 00000 (running)"),
                "{shown}"
            );
            assert!(
                shown.contains(&format!("({} not shown)", 600 - details.len())),
                "{shown}"
            );
        }
    }

    #[test]
    fn disconnect_before_startup_hello_reports_child_failure() {
        // Socket setup temporarily changes cwd; isolate it from other tests.
        const FIXTURE: &str = "TRK_STARTUP_DISCONNECT_FIXTURE";
        if std::env::var_os(FIXTURE).is_none() {
            let dir = tempfile::tempdir_in(".").unwrap();
            fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
            let output = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "server::client::tests::disconnect_before_startup_hello_reports_child_failure",
                ])
                .current_dir(dir.path())
                .env(FIXTURE, "1")
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{output:?}\n{}",
                String::from_utf8_lossy(&output.stdout)
            );
            return;
        }

        let home = TrackerHome::new(std::env::current_dir().unwrap());
        let result = std::thread::scope(|scope| {
            Client::discover_with(&home, Mode::Local, IdentityCheck::Status, true, |home| {
                let (owner, listener) = socket::Socket::bind(&home.dir, Mode::Local)?;
                let mut child = Command::new("sh")
                    .args(["-c", "read -r line; exit 1"])
                    .stdin(Stdio::piped())
                    .spawn()?;
                let exit = child.stdin.take().unwrap();
                scope.spawn(move || {
                    let deadline = Instant::now() + TIMEOUT;
                    let stream = loop {
                        match listener.accept() {
                            Ok((stream, _)) => break stream,
                            Err(e) if e.kind() == ErrorKind::WouldBlock => pause(deadline).unwrap(),
                            Err(e) => panic!("accept: {e}"),
                        }
                    };
                    stream.set_read_timeout(Some(TIMEOUT)).unwrap();
                    let mut stream = BufReader::new(stream);
                    let mut headers = String::new();
                    while !headers.ends_with("\r\n\r\n") {
                        assert_ne!(stream.read_line(&mut headers).unwrap(), 0);
                    }
                    assert!(headers.starts_with("GET /api/v1/server "));
                    drop(listener);
                    drop(owner);
                    drop(stream);
                    drop(exit);
                });
                Ok(child)
            })
        });
        let Err(error) = result else {
            panic!("unready owner accepted");
        };
        assert_eq!(error.code(), Code::InvalidState, "{error}");
        assert!(error.hint().unwrap().contains("trk server run"));
        assert!(!home.dir.join("server/api.sock").exists());
    }
}
