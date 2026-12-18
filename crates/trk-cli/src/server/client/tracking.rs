//! A cold request bootstraps the service. Once a listener answers, never
//! switch transports or owners, even after a lost response.
use std::io::ErrorKind;

use serde::de::DeserializeOwned;
use serde_json::Value;
use trk_app::tracking::runtime::{Action, Context, Projection, Query};
use trk_app::tracking::{Caller, Change, Read, queries};
use trk_core::{Code, Error, Result};
use uuid::Uuid;

use super::{Client, exchange, incompatible, socket};
use crate::env::Env;
use crate::render::Out;
use crate::server::terminal;
use crate::server::tracking::{Grant, Reply, Request, Write as Mutation};

pub(crate) fn output(result: Projection) -> Out {
    match result.text {
        Some(text) => Out::Text(text, result.data),
        None if result.silent => Out::Silent(result.data),
        None => Out::Data(result.data),
    }
}

fn context(color: bool) -> Result<Context> {
    Ok(Context {
        cwd: std::env::current_dir()?,
        rex_block: std::env::var("REX_BLOCK").ok(),
        rex_client: std::env::var("REX_CLIENT").ok(),
        hc_terminal: std::env::var("HC_TERMINAL_ID").ok(),
        herdr_space: std::env::var("TRK_HERDR_SPACE").ok(),
        color,
    })
}

pub(crate) fn query(env: &Env, query: Query, color: bool) -> Result<Projection> {
    let mut caller = env.invocation()?;
    caller.context = Some(context(color)?);
    send(
        env,
        &mut caller,
        &Request::Read(Read::Runtime(Box::new(query))),
    )
}

pub(crate) fn action(
    env: &Env,
    action: Action,
    color: bool,
    completed: &[crate::check::CheckView],
) -> Result<Out> {
    let mut caller = env.invocation()?;
    caller.context = Some(context(color)?);
    // A human starting an independent run or queue pass is not acting
    // under a parent agent's claim. Managed agents keep their generation.
    if matches!(action, Action::Launch(_) | Action::Check { .. })
        && caller
            .actor
            .as_deref()
            .is_some_and(|id| id.starts_with("human:"))
    {
        caller.authority = None;
    }
    let key = Uuid::new_v4();
    let request = Request::Write {
        key,
        change: Change::Runtime(Box::new(action)),
        dry_run: false,
    };
    let Request::Write {
        change: Change::Runtime(action),
        ..
    } = &request
    else {
        unreachable!()
    };
    if terminal::required(action) {
        let ticket: terminal::Ticket = send(env, &mut caller, &request)?;
        if ticket.executor != key {
            return Err(incompatible("incorrect executor reservation"));
        }
        if let Some(run) = &mut caller.authority {
            run.generation = ticket.generation;
        }
        terminal::handoff(env, &caller, action, key, completed)
    } else {
        send(env, &mut caller, &request).map(output)
    }
}

pub(crate) fn read<T: DeserializeOwned>(env: &Env, read: impl Into<Read>) -> Result<T> {
    send(env, &mut env.invocation()?, &Request::Read(read.into()))
}

pub(crate) fn write(env: &Env, change: impl Into<Change>, dry_run: bool) -> Result<Value> {
    let change = change.into();
    let mut caller = env.invocation()?;
    if matches!(change, Change::Resume { .. }) {
        caller.context = Some(context(false)?);
    }
    send(
        env,
        &mut caller,
        &Request::Write {
            key: Uuid::new_v4(),
            change,
            dry_run,
        },
    )
}

pub(crate) fn complete(prefix: &str) -> Result<Vec<String>> {
    read(
        &Env::installation(&crate::Global::default())?,
        queries::Read::Complete {
            prefix: prefix.into(),
        },
    )
}

fn send<T: DeserializeOwned>(env: &Env, caller: &mut Caller, request: &Request) -> Result<T> {
    let Some(client) = Client::status(env)? else {
        return crate::server::tracking::isolated(&env.loc.home, caller, request, None);
    };
    send_to(client, caller, request)
}

pub(in crate::server) fn send_to<T: DeserializeOwned>(
    mut client: Client,
    caller: &mut Caller,
    request: &Request,
) -> Result<T> {
    // Keep the negotiated instance, not the start lock, through long polls.
    client.transition = None;
    let (route, key, body) = match request {
        Request::Read(read) => ("tracking/read", None, serde_json::to_vec(&read)?),
        Request::Write {
            key,
            change,
            dry_run,
        } => (
            "tracking/write",
            Some(*key),
            serde_json::to_vec(&Mutation {
                change,
                dry_run: *dry_run,
            })?,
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
