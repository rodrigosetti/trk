//! Local API operations share the tracker's write lock and commit record.

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::model::ActorId;
use crate::{Code, Ctx, Error, Result, Store};

// Kept byte-stable for offline installation schema admission.
pub(crate) const RECEIPT_SCHEMA: &str = "CREATE TABLE IF NOT EXISTS api_operation (
                id BLOB PRIMARY KEY NOT NULL, binding BLOB NOT NULL, response TEXT
             ) WITHOUT ROWID";

/// An external action may only be dispatched by the first committer. There
/// is deliberately no timeout or takeover of an uncertain reservation.
pub enum Outcome<T> {
    Recorded(Value),
    Dispatch(T),
    Uncertain,
    Conflict,
}

impl Store {
    /// Reauthorize after acquiring the lock, even for a cached result. Replays
    /// do not sweep leases, renew claims, or run the mutation again.
    ///
    /// # Errors
    /// Propagates actor, authorization, mutation and journal errors. A reused ID
    /// with a different binding returns `Outcome::Conflict`, not an error.
    pub fn operation<T>(
        &mut self,
        actor: &str,
        id: Uuid,
        binding: &impl Serialize,
        authorize: impl FnOnce(&Ctx) -> Result<()>,
        apply: impl FnOnce(&Ctx) -> Result<Outcome<T>>,
    ) -> Result<Outcome<T>> {
        self.journal(actor, id, binding, authorize, |ctx| {
            ctx.ensure_actor(actor, None)?;
            ctx.sweep_leases()?;
            apply(ctx)
        })
    }

    /// Reserve an external operation without advancing tracker state. The
    /// domain operation owns its transactions, including any lease sweep.
    /// A preparation error vetoes only a new dispatch, never a recorded one.
    ///
    /// # Errors
    /// Propagates authorization and journal errors, and `prepared` errors for new dispatches.
    pub fn reserve_dispatch(
        &mut self,
        actor: &str,
        id: Uuid,
        binding: &impl Serialize,
        authorize: impl FnOnce(&Ctx) -> Result<()>,
        prepared: Result<()>,
    ) -> Result<Outcome<()>> {
        self.journal(actor, id, binding, authorize, |_| {
            prepared.map(Outcome::Dispatch)
        })
    }

    fn journal<T>(
        &mut self,
        actor: &str,
        id: Uuid,
        binding: &impl Serialize,
        authorize: impl FnOnce(&Ctx) -> Result<()>,
        apply: impl FnOnce(&Ctx) -> Result<Outcome<T>>,
    ) -> Result<Outcome<T>> {
        let digest = Sha256::digest(serde_json::to_vec(binding)?);
        let tx = Transaction::new_unchecked(self.conn(), TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            conn: &tx,
            actor: Some(ActorId::parse(actor)?),
            opts: &self.opts,
            now: self.now(),
            launch_id: None,
        };
        authorize(&ctx)?;
        // Additive, lazy extension of installation storage: read-only startup
        // and existing v30 CLI clients require neither migration nor a sidecar.
        tx.execute_batch(RECEIPT_SCHEMA)?;
        if let Some((saved, response)) = tx
            .query_row(
                "SELECT binding, response FROM api_operation WHERE id = ?1",
                [id.as_bytes()],
                |r| Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional()?
        {
            return Ok(if saved != digest.as_slice() {
                Outcome::Conflict
            } else if let Some(response) = response {
                Outcome::Recorded(serde_json::from_str(&response)?)
            } else {
                Outcome::Uncertain
            });
        }
        let result = apply(&ctx)?;
        let response = match &result {
            Outcome::Recorded(data) => Some(serde_json::to_string(data)?),
            Outcome::Dispatch(_) => None,
            Outcome::Conflict | Outcome::Uncertain => return Ok(result),
        };
        tx.execute(
            "INSERT INTO api_operation(id, binding, response) VALUES (?1, ?2, ?3)",
            params![id.as_bytes(), digest.as_slice(), response],
        )?;
        tx.commit()?;
        Ok(result)
    }

    /// Publish a non-secret receipt only after a one-shot dispatch succeeded.
    /// A crash before this update leaves the reservation permanently uncertain.
    ///
    /// # Errors
    /// Fails if the ID and binding no longer identify a pending dispatch or if
    /// the binding or receipt cannot be encoded or stored.
    pub fn record_dispatch(
        &mut self,
        id: Uuid,
        binding: &impl Serialize,
        receipt: &Value,
    ) -> Result<()> {
        let digest = Sha256::digest(serde_json::to_vec(binding)?);
        let rows = self.conn().execute(
            "UPDATE api_operation SET response = ?3
             WHERE id = ?1 AND binding = ?2 AND response IS NULL",
            params![
                id.as_bytes(),
                digest.as_slice(),
                serde_json::to_string(receipt)?
            ],
        )?;
        if rows != 1 {
            return Err(Error::new(
                Code::InvalidState,
                "dispatch reservation changed",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct Managed {
    pub actor: String,
    pub run_id: crate::identity::RunId,
    pub generation: crate::identity::AuthorityGeneration,
    pub claim: i64,
    pub role: String,
    pub issue: crate::identity::IssueId,
    pub repository: Option<String>,
}

impl Ctx<'_> {
    /// Resolve from the current joined records, not a run label or an actor
    /// supplied by a client. A waiting, provisional or expired claim cannot
    /// issue credentials, even before the next lease sweep.
    ///
    /// # Errors
    /// Returns `NotPermitted` without current authority for this run and generation.
    /// Propagates errors reading the authority records.
    pub fn managed(
        &self,
        run_id: &crate::identity::RunId,
        generation: crate::identity::AuthorityGeneration,
    ) -> Result<Managed> {
        self.conn
            .query_row(
                "SELECT r.actor, r.id, r.authority_generation, c.id, c.agent, i.id, i.repository_id
                 FROM run r JOIN run_session s ON s.run_id = r.id
                 JOIN claim c ON c.id = r.current_claim AND c.run_id = r.id
                 JOIN issue i ON i.id = r.issue_id AND i.id = c.issue_id
                 JOIN actor a ON a.id = r.actor AND a.id = c.actor
                 WHERE r.id = ?1 AND r.authority_generation = ?2 AND c.authority_generation = ?2
                   AND r.ended_at IS NULL AND r.phase = 'started' AND s.revoked = 0
                   AND i.state = 'claimed' AND i.repository_id IS r.repository_id
                   AND c.released_at IS NULL AND c.lease_until COLLATE trk_timestamp > ?3
                   AND a.kind = 'agent' AND length(trim(c.agent)) > 0",
                params![run_id, generation, self.now.to_string()],
                |r| {
                    Ok(Managed {
                        actor: r.get(0)?,
                        run_id: r.get(1)?,
                        generation: r.get(2)?,
                        claim: r.get(3)?,
                        role: r.get(4)?,
                        issue: r.get(5)?,
                        repository: r.get(6)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| Error::new(Code::NotPermitted, "no current managed authority"))
    }
}
