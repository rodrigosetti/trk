//! Drain an existing authorization, never select new work or run a handler.

use super::{
    Code, Env, Error, Interrupt, Kind, Lock, Out, Result, deliver_wake, lifecycle, lock, run_gate,
};
use serde_json::json;
use trk_core::worker::{Continuation, Resumption};

pub(crate) fn continue_worker(env: &Env, name: &str, seq: i64) -> Result<Out> {
    let _fence = lifecycle::migration_fence(&env.loc.home.dir)?
        .ok_or_else(|| Error::new(Code::Busy, crate::server::workers::CONFLICT))?;
    let actor = env.actor()?;
    let Ok(mut owner) = lock(env, actor)? else {
        return Ok(Out::Silent(json!({"busy": true})));
    };
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let Some(pending) = store.read(None, |c| {
        Ok(c.next_resumption()?
            .filter(|r| r.seq == seq && r.worker == name && r.actor == actor))
    })?
    else {
        return Ok(Out::Silent(json!({"skipped":true})));
    };
    let id = &pending.issue;
    let result = match &pending.request {
        Continuation::Gate { result_id } => (|| {
            // Compare the exact undisposed observation under the same lock
            // used by normal passes. Never fall through to a fresh attempt.
            let job = store.write(actor, false, |c| {
                owner.admitted(c)?;
                let Some(wait) = c
                    .accepted_wait(id)?
                    .filter(|w| w.wait_id == pending.wait_id)
                else {
                    return Ok(None);
                };
                if c.latest_gate_result(&wait.wait_id)?
                    .is_none_or(|r| r.result_id != *result_id || r.disposition.is_some())
                {
                    return Err(Error::new(Code::InvalidState, "queued gate result changed"));
                }
                let execution = c.reserve_execution(id, Kind::Resume, Some(&wait))?;
                Ok(Some((c.issue(id)?, wait, c.issue_revision(id)?, execution)))
            })?;
            if let Some((issue, wait, revision, execution)) = job {
                let mut task = Lock::new(&owner, execution);
                run_gate(&mut task, &Interrupt::new()?, &issue, &wait, revision)?;
            }
            Ok(())
        })(),
        Continuation::Human {
            message,
            allow_pass_wake,
            start_if_gone,
        } => crate::run::resume_locked(
            env,
            id,
            message,
            *allow_pass_wake,
            *start_if_gone,
            Some(&pending.wait_id),
            Some(seq),
        )
        .map(|_| ()),
        Continuation::Chat { message } => resume_chat(env, &mut store, &pending, message),
    };
    if let Err(error) = result {
        // No disposition was committed. A signal before restoration must
        // release the execution fence, not retire the waiting session.
        if error.code() == Code::Busy
            || matches!(&error, Error::Io(e) if e.kind() == std::io::ErrorKind::Interrupted)
        {
            return Ok(Out::Silent(json!({"busy":true})));
        }
        // Route disappeared or policy was revoked before restoration. Do not
        // retry the instruction or silently resume checking a superseded gate.
        // Post-claim failures already compensate their exact claim instead.
        store.write(trk_core::wake::QUEUE_WAKE_ACTOR, false, |c| {
            owner.admitted(c)?;
            if c.resumption(id)?.is_some_and(|r| r.seq == seq) {
                c.reopen(
                    id,
                    Some(&format!(
                        "Queued {} continuation could not start: {error}. Work remains pending.",
                        pending.request.kind()
                    )),
                )?;
            }
            Ok(())
        })?;
        // The issue already records the failure. Do not put unrelated
        // admissions into worker launch backoff for a rejected delivery.
        eprintln!("trk: {id}: {error}");
    }
    owner.release()?;
    Ok(Out::Silent(json!({"issue":id})))
}

// The reporting turn has ended. Unlike immediate chat restoration a delayed
// report needs an actual wake, but never a replacement or an extra grant.
fn resume_chat(
    env: &Env,
    store: &mut trk_core::Store,
    pending: &Resumption,
    message: &str,
) -> Result<()> {
    let id = &pending.issue;
    let actor = env.actor()?;
    let (wait, recorded) = store.read(None, |c| {
        Ok((c.wait_record(&pending.wait_id)?, c.session_claim(id)?))
    })?;
    let session =
        crate::run::waiting_session(env, id, wait.original_claim.as_ref(), recorded.as_ref())
            .map_err(|failure| Error::new(Code::InvalidState, failure.detail))?;
    let Some((claim, execution)) = store.write(actor, false, |c| {
        if c.next_resumption()?.is_none_or(|r| r.seq != pending.seq) {
            return Ok(None);
        }
        let execution = c.reserve_execution(id, Kind::Resume, Some(&wait))?;
        let claim = c.resume_chat(id, message)?;
        execution.phase(c, "delivering", Some(claim.id))?;
        Ok(Some((claim.id, execution)))
    })?
    else {
        return Ok(());
    };
    let instructions = format!(
        "Your queued chat reply for {id} was admitted. Verify your restored claim and generation before continuing. This is not human CLI authorization.\n\nReported reply:\n{message}"
    );
    let delivery = deliver_wake(
        store,
        &execution,
        claim,
        Some(&session),
        env,
        "chat-resume",
        &instructions,
    );
    store.write(actor, false, |c| {
        execution.phase(c, "finished", Some(claim))?;
        match delivery {
            Ok(()) => {
                c.record_wait_delivery(
                    id,
                    claim,
                    "delivered",
                    "Queued chat continuation delivered.",
                )?;
            }
            Err(problem) => {
                c.check_wake_failed(id, claim)?;
                c.note(id, &problem.detail, None)?;
            }
        }
        execution.release(c)
    })
}
