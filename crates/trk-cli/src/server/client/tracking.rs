//! A stopped home starts a private request-scoped service. Once a listener
//! answers, never switch transports or owners, even after a lost response.
use std::io::{ErrorKind, Write};
use std::process::{Command, Stdio};

use serde::de::DeserializeOwned;
use serde_json::Value;
use trk_app::tracking::{Caller, Change, Read, queries};
use trk_core::{Code, Error, Result};
use uuid::Uuid;

use super::{Client, exchange, incompatible, socket};
use crate::env::Env;
use crate::server::tracking::{Grant, Reply, Request, Write as Mutation};

pub(crate) fn read<T: DeserializeOwned>(env: &Env, read: impl Into<Read>) -> Result<T> {
    send(env, Request::Read(read.into()))
}

pub(crate) fn write(env: &Env, change: impl Into<Change>, dry_run: bool) -> Result<Value> {
    send(
        env,
        Request::Write {
            key: Uuid::new_v4(),
            change: change.into(),
            dry_run,
        },
    )
}

pub(crate) fn complete(prefix: &str) -> Result<Vec<String>> {
    read(
        &Env::installation(&Default::default())?,
        queries::Read::Complete {
            prefix: prefix.into(),
        },
    )
}

fn send<T: DeserializeOwned>(env: &Env, request: Request) -> Result<T> {
    let mut caller = env.invocation()?;
    let Some(client) = Client::status(env)? else {
        return cold(env, caller, request);
    };
    let (route, key, body) = match request {
        Request::Read(read) => ("tracking/read", None, serde_json::to_vec(&read)?),
        Request::Write {
            key,
            change,
            dry_run,
        } => (
            "tracking/write",
            Some(key),
            serde_json::to_vec(&Mutation { change, dry_run })?,
        ),
    };
    let mut attempt = || -> Result<Reply<T>> {
        let instance = Some(client.hello.instance.as_str());
        let context = serde_json::to_vec(&caller)?;
        let Grant { token, generation } = exchange(
            socket::connect(&client.dir)?,
            "tracking/session",
            instance,
            &context,
            None,
            None,
        )?;
        if let Some(run) = &mut caller.authority {
            if generation.is_none() || (run.generation.is_some() && run.generation != generation) {
                return Err(incompatible("invalid run generation"));
            }
            run.generation = generation;
        }
        if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(incompatible("invalid private session"));
        }
        exchange(
            socket::connect(&client.dir)?,
            route,
            instance,
            &body,
            Some(&token),
            key,
        )
    };
    // Only a transport disconnect is retryable. Keep the original key and
    // exact input; the transaction journal fences duplicate external effects.
    let reply = match attempt() {
        Err(Error::Io(e))
            if matches!(
                e.kind(),
                ErrorKind::BrokenPipe
                    | ErrorKind::UnexpectedEof
                    | ErrorKind::ConnectionReset
                    | ErrorKind::ConnectionAborted
            ) =>
        {
            attempt()
        }
        result => result,
    };
    reply.map_err(|err| match err {
        Error::Io(_) => Error::new(Code::Busy, "lost connection to the tracking service")
            .with_hint("Check `trk server status` and `trk server logs`; inspect the issue and history before repeating a write."),
        other => other,
    })?.map_err(Error::Coded)
}

fn cold<T: DeserializeOwned>(env: &Env, caller: Caller, request: Request) -> Result<T> {
    let input = serde_json::to_vec(&(caller, request))?;
    let mut command = Command::new(std::env::current_exe()?);
    crate::env::clear_git_context(&mut command);
    for key in crate::server::CALLER_VARS {
        command.env_remove(key);
    }
    let mut child = command
        .args(["server", "request"])
        .env_remove("COMPLETE")
        .env("TRK_HOME", &env.loc.home.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let sent = child.stdin.take().unwrap().write_all(&input);
    let response = child.wait_with_output()?;
    sent?;
    if !response.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            "tracking service exited before replying",
        )
        .with_hint(
            "Check TRK_HOME and `trk server status`; inspect history before repeating a write.",
        ));
    }
    serde_json::from_slice::<Reply<T>>(&response.stdout)?.map_err(Error::Coded)
}
