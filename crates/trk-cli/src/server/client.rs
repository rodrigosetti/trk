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
        })
    }

    fn check(&self, home: &TrackerHome, mode: Mode, env: Option<&Env>) -> Result<()> {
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
        // Stop must remain possible after a configuration edit or storage failure.
        if let Some(env) = env {
            if self.database != identity(&home.db)? {
                return Err(incompatible("database replaced"));
            }
            if self.user != env.user.user.email {
                return Err(incompatible("configured user changed"));
            }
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
    exchange(stream, route, instance, &[], None, None).map_err(Error::from)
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
    fn disconnected(&self) -> bool {
        matches!(
            self,
            Self::Io {
                kind: ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted,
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
) -> std::result::Result<T, ExchangeError> {
    let io = |operation, kind| ExchangeError::Io {
        route,
        operation,
        kind,
    };
    let timeout = if token.is_some() {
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
    // Serialize start, pairing and stop through the final acknowledgement.
    transition: Option<fs::File>,
}

impl Client {
    pub(super) fn ensure(env: &Env, mode: Mode) -> Result<Self> {
        Self::discover(&env.loc.home, mode, Some(env), mode == Mode::Local)?
            .ok_or_else(|| incompatible("foreground owner exited"))
    }

    pub(super) fn status(env: &Env) -> Result<Option<Self>> {
        Self::discover(&env.loc.home, Mode::Local, Some(env), false)
    }

    fn discover(
        home: &TrackerHome,
        mode: Mode,
        env: Option<&Env>,
        start: bool,
    ) -> Result<Option<Self>> {
        Self::discover_with(home, mode, env, start, launch)
    }

    fn discover_with(
        home: &TrackerHome,
        mode: Mode,
        env: Option<&Env>,
        start: bool,
        launch: impl Fn(&TrackerHome) -> Result<Child>,
    ) -> Result<Option<Self>> {
        let dir = match socket::directory(&home.dir, mode, start) {
            Err(e) if !start && e.kind() == ErrorKind::NotFound => return Ok(None),
            result => result?,
        };
        let deadline = Instant::now() + TIMEOUT;
        let transition = if start || env.is_none() {
            let file = socket::private_file(&dir.join("start.lock"), true)?;
            loop {
                match file.try_lock() {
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
                    let hello: Hello = match exchange(stream, "server", None, &[], None, None) {
                        Ok(hello) => hello,
                        Err(error) => {
                            if error.disconnected() {
                                check_startup_disconnect(child.as_mut(), &dir, deadline)?;
                            }
                            return Err(error.into());
                        }
                    };
                    hello.check(home, mode, env)?;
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

    pub(super) fn stop(home: &TrackerHome) -> Result<()> {
        let Some(client) = Self::discover(home, Mode::Local, None, false)? else {
            return Ok(());
        };
        let id = &client.hello.instance;
        let receipt: String = request(socket::connect(&client.dir)?, "server/stop", Some(id))?;
        if receipt != *id {
            return Err(incompatible("shutdown owner changed"));
        }
        let deadline = Instant::now() + TIMEOUT;
        while socket::locked(&client.dir)? {
            pause(deadline)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::unix::fs::PermissionsExt;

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
            Client::discover_with(&home, Mode::Local, None, true, |home| {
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
