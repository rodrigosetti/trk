use std::path::Path;

use serde_json::Value;
use trk_app::tracking::lifecycle::{Change, Read, Worktree};
use trk_core::error::bad_args;
use trk_core::{Code, Ctx, Error, Result, Store};

use crate::env::Env;
use crate::gates::{self, Admission, Parameters};

pub(super) fn read(env: &Env, store: &Store, request: Read) -> Result<Value> {
    match request {
        Read::Gates { id } => Ok(serde_json::to_value(gates::for_issue_from_store(
            env, &id, store,
        )?)?),
        Read::GateOrigin { id, name } => Ok(serde_json::to_value(gates::gate_origin(
            env, store, &id, &name,
        )?)?),
    }
}

pub(super) fn prepare(
    env: &Env,
    store: &Store,
    change: &Change,
) -> Result<(Option<Admission>, Option<Env>)> {
    match change {
        Change::Claim {
            worktree: Some(Worktree::Implicit { primary, toplevel }),
            ..
        } => {
            // The service's own cwd is unrelated. Verify the caller's pair before
            // the transaction; the claim also checks the stored checkout identity.
            let root = Path::new(toplevel);
            if !root.is_absolute()
                || !crate::env::git_info(root)
                    .is_some_and(|git| git.toplevel == root && git.primary == Path::new(primary))
            {
                return Err(bad_args("invalid invocation worktree"));
            }
        }
        Change::Wait {
            id,
            gate: Some(gate),
            force,
            ..
        } => {
            if *force {
                return Err(bad_args("named gates do not accept --force"));
            }
            let (admission, selected) = gates::accept(
                env,
                store,
                id,
                &gate.name,
                Parameters {
                    inputs: gate.params.clone(),
                    script: gate.script.as_deref(),
                },
                gate.on_pass,
                gate.every.as_deref(),
            )?;
            return Ok((Some(admission.recheck(&env.reload()?)?), selected));
        }
        _ => {}
    }
    Ok((None, None))
}

pub(super) fn apply(c: &Ctx<'_>, change: Change, admission: Option<Admission>) -> Result<Value> {
    change.apply(c, super::SHOWN, |reason| {
        admission
            .ok_or_else(|| Error::new(Code::Internal, "missing gate admission"))?
            .write(c, reason)
    })
}
