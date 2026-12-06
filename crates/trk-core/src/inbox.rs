//! Durable host-owned admission. Transcript text is context, never authority.
//! Every effect rechecks its immutable grant while the effect owner holds the
//! Store write transaction. Acknowledgement is not an exactly-once receipt.

use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::{Code, Error, Result, bad_args};
use crate::run::RunRecord;
use crate::store::{Ctx, Store};
use crate::system::{self, ProcessIdentity};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExecutionGrant {
    pub run_id: String,
    pub message_id: String,
    pub generation: i64,
    pub instance_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InboxMessage {
    pub grant: ExecutionGrant,
    pub source: String,
    pub actor: String,
    pub text: String,
    pub state: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostCapabilities {
    pub admission_consumption: bool,
    pub provenance: bool,
    pub pending_revocation: bool,
    pub cancellation_settlement: bool,
    pub restore: bool,
    /// Host admission before provider dispatch; remote inference may outlive it.
    pub provider_admission: bool,
    pub tools: bool,
    /// Original-grant verification at each supported mutation's execution owner.
    pub mutation_fencing: bool,
}

impl HostCapabilities {
    fn qualified(&self) -> bool {
        self.admission_consumption
            && self.provenance
            && self.pending_revocation
            && self.cancellation_settlement
            && self.restore
            && self.provider_admission
            && self.tools
            && self.mutation_fencing
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostQualification {
    pub adapter: String,
    pub version: String,
    pub capabilities: HostCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostBinding {
    pub run_id: String,
    pub instance_id: String,
    pub adapter: String,
    pub version: String,
    pub conversation: String,
    pub host: String,
    pub pid: i64,
    pub birth: String,
    pub cwd: String,
    pub capabilities: HostCapabilities,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum InboxEffect {
    Note { text: String },
    Read { path: String },
    Write { path: String, text: String },
    Wait { reason: String },
    Release { reason: String },
    Close { message: String },
}

/// Fixed supervisor operations do not lend a closure host execution authority.
pub enum HostSupervisorAction<'a> {
    Started,
    Renew {
        worker_slots: &'a std::collections::BTreeMap<String, usize>,
    },
    Revoke {
        reason: &'a str,
    },
    End {
        reason: &'a str,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostSupervisorResult {
    Current,
    Recovered,
    Lost,
    Revoked,
    Ended,
}

impl Store {
    /// Only the process that staged this launch may record its late reply.
    /// This exception cannot renew leases, admit work, or replace a host.
    pub fn host_launch_reply(
        &mut self,
        actor: &str,
        run_id: &str,
        window_id: &str,
        block_id: &str,
    ) -> Result<()> {
        let tx = rusqlite::Transaction::new_unchecked(
            self.conn(),
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor: Some(crate::model::ActorId::parse(actor)?),
            opts: &self.opts,
            effects_allowed: false,
        };
        let evidence: Option<(i64, String, String)> = ctx
            .conn
            .query_row(
                "SELECT pid,birth,host FROM run_host_preparation WHERE run_id=?1",
                [run_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        let (pid, birth, host) =
            evidence.ok_or_else(|| denied("run has no hosted launch admission"))?;
        if pid != i64::from(std::process::id())
            || system::hostname() != Some(host.as_str())
            || system::process_identity(pid) != Some(ProcessIdentity { pid, birth })
        {
            return Err(denied(
                "only the original launch process may record its reply",
            ));
        }
        ctx.rex_record_reply(run_id, window_id, block_id)?;
        drop(ctx);
        tx.commit()?;
        Ok(())
    }

    pub fn host_supervise(
        &mut self,
        actor: &str,
        run_id: &str,
        action: HostSupervisorAction<'_>,
    ) -> Result<HostSupervisorResult> {
        let tx = rusqlite::Transaction::new_unchecked(
            self.conn(),
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor: Some(crate::model::ActorId::parse(actor)?),
            opts: &self.opts,
            effects_allowed: true,
        };
        let run = ctx.run_record(run_id)?;
        if run.actor != actor
            || ctx.opts.run_authority.as_ref().is_none_or(|a| {
                a.run_id != run_id || a.generation.is_some_and(|g| g != run.authority_generation)
            })
        {
            return Err(denied("supervisor run authority does not match"));
        }
        let evidence: Option<(i64, String, String)> = ctx
            .conn
            .query_row(
                "SELECT pid,birth,host FROM run_session WHERE run_id=?1 AND pid IS NOT NULL",
                [run_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?;
        let (pid, birth, host) =
            evidence.ok_or_else(|| denied("original supervisor evidence is absent"))?;
        if pid != i64::from(std::process::id())
            || system::hostname() != Some(host.as_str())
            || system::process_identity(pid) != Some(ProcessIdentity { pid, birth })
        {
            return Err(denied(
                "only the original supervisor may operate its lifecycle",
            ));
        }
        ctx.sweep_leases()?;
        let outcome = match action {
            HostSupervisorAction::Started => {
                ctx.rex_started(run_id)?;
                HostSupervisorResult::Current
            }
            HostSupervisorAction::Revoke { reason } => {
                ctx.inbox_revoke_pending(run_id, reason)?;
                HostSupervisorResult::Revoked
            }
            HostSupervisorAction::End { reason } => {
                ctx.inbox_revoke_pending(run_id, reason)?;
                ctx.event(
                    Some(&run.issue_id),
                    "note",
                    json!({"body": reason, "run_id": run_id}),
                )?;
                ctx.run_session_ended()?;
                HostSupervisorResult::Ended
            }
            HostSupervisorAction::Renew { worker_slots } => {
                let latest = ctx.latest_claim(&run.issue_id)?;
                let run = ctx.run_record(run_id)?;
                if latest.as_ref().is_none_or(|claim| {
                    claim.run_id.as_deref() != Some(run_id) || claim.actor != actor
                }) || matches!(
                    run.outcome.as_deref(),
                    Some("reopened" | "stolen" | "session_ended")
                ) {
                    HostSupervisorResult::Lost
                } else if run.outcome.as_deref() == Some("expired") {
                    ctx.recover_claim(&run.issue_id, worker_slots)?;
                    HostSupervisorResult::Recovered
                } else {
                    if let Some(claim) = ctx.active_claim(&run.issue_id)?
                        && claim.run_id.as_deref() == Some(run_id)
                        && claim.lease_until.is_some()
                    {
                        ctx.renew(&run.issue_id, None)?;
                    }
                    HostSupervisorResult::Current
                }
            }
        };
        drop(ctx);
        tx.commit()?;
        Ok(outcome)
    }
}

fn denied(message: &str) -> Error {
    Error::new(Code::NotPermitted, message)
}

impl Ctx<'_> {
    /// Ordinary CLI processes cannot impersonate a hosted actor by copying its
    /// environment. Broker calls still pass immutable grants to effect owners.
    pub(crate) fn guard_host_write(&self) -> Result<()> {
        if self.actor.as_ref().is_some_and(|actor| !actor.is_agent()) {
            return Ok(());
        }
        let run: Option<String> = self
            .conn
            .query_row(
                "SELECT h.run_id FROM run_host h JOIN run r ON r.id=h.run_id
             WHERE r.actor=?1 OR r.id=?2 ORDER BY (r.id=?2) DESC,r.rowid DESC LIMIT 1",
                params![
                    self.actor_str(),
                    self.opts.run_authority.as_ref().map(|a| &a.run_id)
                ],
                |r| r.get(0),
            )
            .optional()?;
        let Some(run) = run else {
            return Ok(());
        };
        let mut binding = self
            .host_binding(&run)?
            .ok_or_else(|| denied("host binding disappeared"))?;
        if self.run_record(&run)?.actor != self.actor_str() {
            return Err(denied("hosted actor does not match"));
        }
        let process = self
            .opts
            .host_process
            .as_ref()
            .ok_or_else(|| denied("hosted runs require their verified broker"))?;
        binding.pid = process.pid;
        binding.birth = process.birth.clone();
        binding.instance_id = self
            .opts
            .host_instance
            .clone()
            .ok_or_else(|| denied("host instance is absent"))?;
        self.host_process_matches(&binding)?;
        self.host_supervisor(&binding)
    }

    fn inbox_write(&self) -> Result<()> {
        if !self.effects_allowed {
            return Err(denied(
                "inbox operations require a non-dry-run Store write transaction",
            ));
        }
        Ok(())
    }

    pub fn host_managed(&self, run_id: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_host WHERE run_id=?1)
             OR EXISTS(SELECT 1 FROM run_inbox WHERE run_id=?1)",
            [run_id],
            |row| row.get(0),
        )?)
    }

    pub fn host_binding(&self, run_id: &str) -> Result<Option<HostBinding>> {
        let binding: Option<String> = self
            .conn
            .query_row(
                "SELECT binding FROM run_host WHERE run_id = ?1",
                [run_id],
                |r| r.get(0),
            )
            .optional()?;
        binding
            .map(|binding| {
                serde_json::from_str(&binding)
                    .map_err(|e| Error::new(Code::Internal, format!("invalid host binding: {e}")))
            })
            .transpose()
    }

    /// Read-only ledger inspection; unaddressed launch intent has no grant.
    pub fn inbox_messages(&self, run_id: &str) -> Result<Vec<Value>> {
        self.run_record(run_id)?;
        let mut statement = self.conn.prepare(
            "SELECT message_id,generation,instance_id,source,actor,text,state,created_at,
             acknowledged_at,settled_at,reason FROM run_inbox WHERE run_id=?1 ORDER BY rowid",
        )?;
        let rows = statement.query_map([run_id], |row| {
            let message_id: String = row.get(0)?;
            let generation: i64 = row.get(1)?;
            let instance: Option<String> = row.get(2)?;
            let grant = instance.map(|instance_id| ExecutionGrant {
                run_id: run_id.into(), message_id: message_id.clone(), generation, instance_id,
            });
            Ok(json!({
                "grant": grant, "run_id": run_id, "message_id": message_id, "generation": generation,
                "source": row.get::<_, String>(3)?, "actor": row.get::<_, String>(4)?,
                "text": row.get::<_, String>(5)?, "state": row.get::<_, String>(6)?,
                "created_at": row.get::<_, String>(7)?, "acknowledged_at": row.get::<_, Option<String>>(8)?,
                "settled_at": row.get::<_, Option<String>>(9)?, "reason": row.get::<_, Option<String>>(10)?,
            }))
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    fn host_qualified(&self, binding: &HostBinding) -> Result<()> {
        let qualification = self
            .opts
            .host_qualification
            .as_ref()
            .ok_or_else(|| denied("host adapter has no trusted qualification"))?;
        if qualification.adapter != binding.adapter
            || qualification.version != binding.version
            || qualification.capabilities != binding.capabilities
            || !binding.capabilities.qualified()
        {
            return Err(denied(
                "host adapter version or capabilities are not qualified",
            ));
        }
        let prepared: Option<String> = self
            .conn
            .query_row(
                "SELECT qualification FROM run_host_preparation WHERE run_id=?1",
                [&binding.run_id],
                |row| row.get(0),
            )
            .optional()?;
        let prepared: HostQualification = serde_json::from_str(
            &prepared
                .ok_or_else(|| denied("run was not explicitly prepared for a qualified host"))?,
        )
        .map_err(|e| Error::new(Code::Internal, e.to_string()))?;
        if &prepared != qualification {
            return Err(denied(
                "host qualification differs from the immutable launch admission",
            ));
        }
        Ok(())
    }

    /// Check the qualified host and its original live supervisor, without granting work.
    pub fn host_route_ready(&self, run_id: &str) -> Result<bool> {
        let Some(binding) = self.host_binding(run_id)? else {
            return Ok(false);
        };
        let result = self
            .host_qualified(&binding)
            .and_then(|()| self.host_supervisor(&binding));
        match result {
            Ok(()) => Ok(true),
            Err(error) if error.code() == Code::NotPermitted => Ok(false),
            Err(error) => Err(error),
        }
    }

    fn host_process_matches(&self, binding: &HostBinding) -> Result<()> {
        let expected = ProcessIdentity {
            pid: binding.pid,
            birth: binding.birth.clone(),
        };
        if system::hostname() != Some(binding.host.as_str())
            || self.opts.host_process.as_ref() != Some(&expected)
            || system::process_identity(binding.pid).as_ref() != Some(&expected)
            || self.opts.host_instance.as_deref() != Some(binding.instance_id.as_str())
        {
            return Err(denied("host process or instance identity does not match"));
        }
        self.host_qualified(binding)
    }

    fn host_supervisor(&self, binding: &HostBinding) -> Result<()> {
        let supervisor: Option<(i64, String, String)> = self.conn.query_row(
            "SELECT pid, birth, host FROM run_session WHERE run_id = ?1 AND revoked = 0 AND pid IS NOT NULL",
            [&binding.run_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        ).optional()?;
        let (pid, birth, host) =
            supervisor.ok_or_else(|| denied("run has no original supervisor evidence"))?;
        let expected = ProcessIdentity { pid, birth };
        if host != binding.host || system::process_identity(pid).as_ref() != Some(&expected) {
            return Err(denied("original supervisor is no longer live"));
        }
        let mut child = binding.pid;
        for _ in 0..256 {
            if child == pid {
                // Recheck both endpoints after traversing kernel ancestry.
                if system::hostname() == Some(binding.host.as_str())
                    && system::process_identity(binding.pid)
                        == Some(ProcessIdentity {
                            pid: binding.pid,
                            birth: binding.birth.clone(),
                        })
                    && system::process_identity(pid).as_ref() == Some(&expected)
                {
                    return Ok(());
                }
                break;
            }
            let Some(identity) = system::process_identity(child) else {
                break;
            };
            let Some(parent) = system::process_parent(child) else {
                break;
            };
            if parent <= 0
                || parent == child
                || system::process_identity(child).as_ref() != Some(&identity)
            {
                break;
            }
            child = parent;
        }
        Err(denied(
            "host is not a descendant of the original run supervisor",
        ))
    }

    /// Recipient validity is independent of the authenticated ingress sender.
    /// Initial launch intent is allowed before a supervisor has been bound.
    fn inbox_recipient_run(&self, run_id: &str) -> Result<RunRecord> {
        let run = self.run_record(run_id)?;
        let current: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run r JOIN claim c ON c.id = r.current_claim
             JOIN issue i ON i.id = r.issue_id
             WHERE r.id = ?1 AND r.ended_at IS NULL
               AND NOT EXISTS (SELECT 1 FROM run_session s WHERE s.run_id=r.id AND s.revoked=1)
               AND c.run_id = r.id AND c.authority_generation = r.authority_generation
               AND c.actor = r.actor AND c.issue_id = r.issue_id AND c.released_at IS NULL
               AND c.lease_until IS NOT NULL AND c.lease_until > ?2 AND i.state = 'claimed')",
            // The transaction may have waited for another writer. Admission
            // uses the effect-owner's current clock, not its dispatch timestamp.
            params![
                run_id,
                crate::model::fmt_ts(self.opts.now.unwrap_or_else(jiff::Timestamp::now))
            ],
            |r| r.get(0),
        )?;
        if !current {
            return Err(denied("run has no current unexpired claim"));
        }
        Ok(run)
    }

    fn inbox_current_run(&self, run_id: &str) -> Result<RunRecord> {
        let run = self.inbox_recipient_run(run_id)?;
        if self
            .actor
            .as_ref()
            .is_none_or(|actor| actor.is_agent() && self.actor_str() != run.actor)
        {
            return Err(denied("caller does not own this run"));
        }
        if self.opts.run_authority.as_ref().is_some_and(|authority| {
            authority.run_id != run.id
                || authority
                    .generation
                    .is_some_and(|g| g != run.authority_generation)
        }) {
            return Err(denied("stale or mismatched run authority"));
        }
        Ok(run)
    }

    /// Register only a broker-observed descendant of the immutable supervisor.
    /// A live or unknown old process cannot be replaced by another actor label.
    pub fn host_register(&self, binding: &HostBinding) -> Result<HostBinding> {
        self.inbox_write()?;
        self.host_process_matches(binding)?;
        self.host_supervisor(binding)?;
        let run = self.run_record(&binding.run_id)?;
        if self.opts.run_authority.as_ref().is_some_and(|authority| {
            authority.run_id != run.id
                || authority
                    .generation
                    .is_some_and(|g| g != run.authority_generation)
        }) {
            return Err(denied("registration has stale or mismatched run authority"));
        }
        if run.phase == "waiting" {
            let waiting = self.latest_claim(&run.issue_id)?;
            if run.ended_at.is_some()
                || self.issue(&run.issue_id)?.state != crate::model::State::Waiting
                || waiting.as_ref().is_none_or(|claim| {
                    claim.run_id.as_deref() != Some(run.id.as_str())
                        || claim.actor != run.actor
                        || claim.authority_generation != Some(run.authority_generation)
                        || claim.release_reason.as_deref() != Some("waiting")
                        || claim.released_at.is_none()
                })
                || self.active_claim(&run.issue_id)?.is_some()
                || self.host_binding(&run.id)?.is_none()
            {
                return Err(denied("run has no original waiting session to restore"));
            }
        } else {
            self.inbox_current_run(&binding.run_id)?;
        }
        if self.actor_str() != run.actor
            || binding.instance_id.trim().is_empty()
            || binding.conversation.trim().is_empty()
            || binding.adapter.trim().is_empty()
            || binding.version.trim().is_empty()
            || !Path::new(&binding.cwd).is_absolute()
        {
            return Err(denied("invalid host registration identity"));
        }
        if let Some(worktree) = &run.worktree {
            let root = std::fs::canonicalize(worktree)?;
            let cwd = std::fs::canonicalize(&binding.cwd)?;
            if !cwd.starts_with(root) {
                return Err(denied("host cwd is outside its owned worktree"));
            }
        }
        if let Some(old) = self.host_binding(&run.id)? {
            if old == *binding {
                return Ok(old);
            }
            if old.instance_id == binding.instance_id
                || old.conversation != binding.conversation
                || old.adapter != binding.adapter
                || old.version != binding.version
                || old.cwd != binding.cwd
            {
                return Err(denied("host identity cannot be rebound"));
            }
            let old_process = system::process_identity(old.pid);
            let gone = system::hostname() == Some(old.host.as_str())
                && (old_process.as_ref().is_some_and(|p| p.birth != old.birth)
                    || system::process_liveness(old.pid) == system::Liveness::Gone);
            if !gone {
                return Err(denied("previous host process is live or unknown"));
            }
        }
        let encoded = serde_json::to_string(binding)
            .map_err(|e| Error::new(Code::Internal, e.to_string()))?;
        self.conn.execute(
            "INSERT INTO run_host(run_id, instance_id, binding, registered_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(run_id) DO UPDATE SET instance_id = excluded.instance_id,
               binding = excluded.binding, registered_at = excluded.registered_at",
            params![run.id, binding.instance_id, encoded, self.ts()],
        )?;
        self.conn.execute(
            "UPDATE run_inbox SET instance_id = ?2, state = 'queued'
             WHERE run_id = ?1 AND generation = ?3 AND state = 'staged'",
            params![run.id, binding.instance_id, run.authority_generation],
        )?;
        Ok(binding.clone())
    }

    fn inbox_input(
        &self,
        run_id: &str,
        source: &str,
        actor: &str,
        text: &str,
    ) -> Result<RunRecord> {
        self.inbox_write()?;
        if source.trim().is_empty() || text.trim().is_empty() {
            return Err(bad_args("inbox source and text must be nonempty"));
        }
        if actor != self.actor_str() {
            return Err(denied(
                "inbox provenance must match its authenticated actor",
            ));
        }
        self.inbox_recipient_run(run_id)
    }

    /// Persist launch instructions before starting a host. This is intent, not a
    /// grant: the first qualified host addresses it once, at the same generation.
    pub fn inbox_stage(
        &self,
        run_id: &str,
        source: &str,
        actor: &str,
        text: &str,
    ) -> Result<String> {
        let run = self.inbox_input(run_id, source, actor, text)?;
        if run.authority_generation != 1
            || self.host_binding(run_id)?.is_some()
            || !matches!(run.phase.as_str(), "reserved" | "launching")
        {
            return Err(denied(
                "only an unregistered initial launch may stage instructions",
            ));
        }
        let qualification = self
            .opts
            .host_qualification
            .as_ref()
            .filter(|q| {
                !q.adapter.trim().is_empty()
                    && !q.version.trim().is_empty()
                    && q.capabilities.qualified()
            })
            .ok_or_else(|| denied("launch staging requires a trusted adapter qualification"))?;
        let encoded = serde_json::to_string(qualification)
            .map_err(|e| Error::new(Code::Internal, e.to_string()))?;
        let previous: Option<String> = self
            .conn
            .query_row(
                "SELECT qualification FROM run_host_preparation WHERE run_id=?1",
                [run_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(previous) = previous {
            if previous != encoded {
                return Err(denied("launch qualification cannot change"));
            }
        } else {
            self.conn.execute(
                "INSERT INTO run_host_preparation(run_id,qualification,pid,birth,host) VALUES (?1,?2,?3,?4,?5)",
                params![
                    run_id, encoded, std::process::id(),
                    system::process_identity(i64::from(std::process::id()))
                        .ok_or_else(|| denied("launch process identity is unavailable"))?.birth,
                    system::hostname().ok_or_else(|| denied("launch host identity is unavailable"))?,
                ],
            )?;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO run_inbox(message_id,run_id,generation,source,actor,text,state,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,'staged',?7)",
            params![
                id,
                run_id,
                run.authority_generation,
                source,
                actor,
                text,
                self.ts()
            ],
        )?;
        Ok(id)
    }

    pub fn inbox_enqueue(
        &self,
        run_id: &str,
        source: &str,
        actor: &str,
        text: &str,
    ) -> Result<InboxMessage> {
        let run = self.inbox_input(run_id, source, actor, text)?;
        let binding = self
            .host_binding(run_id)?
            .ok_or_else(|| denied("run has no registered host"))?;
        self.host_qualified(&binding)?;
        self.host_supervisor(&binding)?;
        if system::hostname() != Some(binding.host.as_str())
            || system::process_identity(binding.pid)
                != Some(ProcessIdentity {
                    pid: binding.pid,
                    birth: binding.birth.clone(),
                })
        {
            return Err(denied("registered host is not live"));
        }
        let message = InboxMessage {
            grant: ExecutionGrant {
                run_id: run_id.into(),
                message_id: uuid::Uuid::new_v4().to_string(),
                generation: run.authority_generation,
                instance_id: binding.instance_id,
            },
            source: source.into(),
            actor: actor.into(),
            text: text.into(),
            state: "queued".into(),
        };
        self.conn.execute(
            "INSERT INTO run_inbox(message_id,run_id,generation,instance_id,source,actor,text,state,created_at)
             VALUES (?1,?2,?3,?4,?5,?6,?7,'queued',?8)",
            params![message.grant.message_id, run_id, run.authority_generation, message.grant.instance_id,
                source, actor, text, self.ts()],
        )?;
        Ok(message)
    }

    fn inbox_host(&self, run_id: &str, instance: &str) -> Result<HostBinding> {
        let binding = self
            .host_binding(run_id)?
            .ok_or_else(|| denied("run has no registered host"))?;
        if binding.instance_id != instance {
            return Err(denied("stale host instance"));
        }
        self.host_process_matches(&binding)?;
        self.host_supervisor(&binding)?;
        let run = self.run_record(run_id)?;
        if self.actor.as_ref().is_none() || self.actor_str() != run.actor {
            return Err(denied("only the registered run actor may consume work"));
        }
        Ok(binding)
    }

    pub fn inbox_next(&self, run_id: &str, instance_id: &str) -> Result<Option<InboxMessage>> {
        self.inbox_write()?;
        self.inbox_host(run_id, instance_id)?;
        // Waiting is an idle host, not execution authority. Never reissue ACKs.
        let run = self.run_record(run_id)?;
        if run.phase == "waiting" {
            return Ok(None);
        }
        self.inbox_current_run(run_id)?;
        self.conn
            .query_row(
                "SELECT message_id,generation,source,actor,text,state FROM run_inbox
             WHERE run_id = ?1 AND instance_id = ?2 AND state = 'queued' AND generation = ?3
               AND NOT EXISTS (SELECT 1 FROM run_inbox WHERE run_id = ?1 AND state = 'acknowledged')
             ORDER BY rowid LIMIT 1",
                params![run_id, instance_id, run.authority_generation],
                |r| {
                    Ok(InboxMessage {
                        grant: ExecutionGrant {
                            run_id: run_id.into(),
                            instance_id: instance_id.into(),
                            message_id: r.get(0)?,
                            generation: r.get(1)?,
                        },
                        source: r.get(2)?,
                        actor: r.get(3)?,
                        text: r.get(4)?,
                        state: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(Into::into)
    }

    fn inbox_check(&self, grant: &ExecutionGrant, state: &str) -> Result<()> {
        self.inbox_host(&grant.run_id, &grant.instance_id)?;
        let run = self.inbox_current_run(&grant.run_id)?;
        let matches: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_inbox WHERE message_id=?1 AND run_id=?2
             AND generation=?3 AND instance_id=?4 AND state=?5)",
            params![
                grant.message_id,
                grant.run_id,
                grant.generation,
                grant.instance_id,
                state
            ],
            |r| r.get(0),
        )?;
        if !matches || grant.generation != run.authority_generation {
            return Err(denied(
                "execution grant is stale, revoked, uncertain, or mismatched",
            ));
        }
        Ok(())
    }

    pub fn inbox_ack(&self, grant: &ExecutionGrant) -> Result<()> {
        self.inbox_write()?;
        self.inbox_check(grant, "queued")?;
        let busy: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_inbox WHERE run_id=?1 AND state='acknowledged')",
            [&grant.run_id],
            |r| r.get(0),
        )?;
        if busy {
            return Err(denied("another inbox message is already acknowledged"));
        }
        self.conn.execute(
            "UPDATE run_inbox SET state='acknowledged',acknowledged_at=?2 WHERE message_id=?1",
            params![grant.message_id, self.ts()],
        )?;
        Ok(())
    }

    /// Owners call this inside the same write transaction as their effect, not
    /// as a dispatch-time permission that can outlive a subsequent revocation.
    pub fn inbox_authorize(&self, grant: &ExecutionGrant) -> Result<()> {
        self.inbox_write()?;
        self.inbox_check(grant, "acknowledged")
    }

    pub fn inbox_complete(&self, grant: &ExecutionGrant) -> Result<()> {
        self.inbox_authorize(grant)?;
        self.conn.execute(
            "UPDATE run_inbox SET state='completed',settled_at=?2 WHERE message_id=?1",
            params![grant.message_id, self.ts()],
        )?;
        Ok(())
    }

    /// Revoke before interrupting provider work. An accepted-but-unsettled turn
    /// stays uncertain; neither cancellation nor reconnection can replay it.
    pub fn inbox_revoke(&self, run_id: &str, reason: &str) -> Result<usize> {
        self.inbox_write()?;
        if self.actor.as_ref().is_none_or(|actor| actor.is_agent()) {
            let instance = self.opts.host_instance.as_deref().ok_or_else(|| {
                denied("revocation requires the registered host or human ingress")
            })?;
            self.inbox_host(run_id, instance)?;
        }
        self.inbox_revoke_pending(run_id, reason)
    }

    fn inbox_revoke_pending(&self, run_id: &str, reason: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE run_inbox SET state=CASE WHEN state='acknowledged' THEN 'uncertain' ELSE 'revoked' END,
             settled_at=?2,reason=?3 WHERE run_id=?1 AND state IN ('staged','queued','acknowledged')",
            params![run_id, self.ts(), reason],
        )?)
    }

    /// The actual effect owner holds the SQLite writer lock through the mutation.
    /// Filesystem completion is not transactional with SQLite and is deliberately
    /// not recorded as an exactly-once receipt; lost replies remain ambiguous.
    pub fn inbox_effect(&self, grant: &ExecutionGrant, action: &InboxEffect) -> Result<Value> {
        self.inbox_authorize(grant)?;
        let run = self.run_record(&grant.run_id)?;
        match action {
            InboxEffect::Note { text } => {
                Ok(json!({"event": self.note(&run.issue_id, text, None)?}))
            }
            InboxEffect::Wait { reason } => {
                self.wait(
                    &run.issue_id,
                    crate::ops::WaitOpts {
                        reason: Some(reason.clone()),
                        ..Default::default()
                    },
                )?;
                Ok(json!({"state": "waiting"}))
            }
            InboxEffect::Release { reason } => {
                self.release_claim(&run.issue_id, false, Some(reason))?;
                Ok(json!({"state": "open"}))
            }
            InboxEffect::Close { message } => {
                self.close(&run.issue_id, "done", Some(message), false)?;
                Ok(json!({"state": "closed"}))
            }
            InboxEffect::Read { path } | InboxEffect::Write { path, .. } => {
                let root = run
                    .worktree
                    .as_deref()
                    .ok_or_else(|| denied("run has no owned workspace"))?;
                workspace_effect(root, path, action, || self.inbox_authorize(grant))
            }
        }
    }
}

#[cfg(unix)]
fn workspace_effect(
    root: &str,
    path: &str,
    action: &InboxEffect,
    authorize: impl Fn() -> Result<()>,
) -> Result<Value> {
    use std::ffi::CString;
    use std::fs::File;
    use std::io::{Read, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::path::Component;

    let components: Vec<_> = Path::new(path).components().collect();
    if components.is_empty()
        || components
            .iter()
            .any(|part| !matches!(part, Component::Normal(_)))
        || components.iter().any(|part| {
            part.as_os_str().to_str().is_some_and(|name| {
                name.eq_ignore_ascii_case(".git") || name.eq_ignore_ascii_case(".trk")
            })
        })
    {
        return Err(denied(
            "workspace paths must be relative and cannot address tracker or Git metadata",
        ));
    }
    let cstring =
        |s: &std::ffi::OsStr| CString::new(s.as_bytes()).map_err(|_| bad_args("path contains NUL"));
    let root = cstring(Path::new(root).as_os_str())?;
    // SAFETY: NUL-terminated paths and valid flags; successful owned FDs are
    // immediately wrapped in File and closed on every exit path.
    let fd = unsafe {
        libc::open(
            root.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut directory = unsafe { File::from_raw_fd(fd) };
    for component in &components[..components.len() - 1] {
        let name = cstring(component.as_os_str())?;
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        directory = unsafe { File::from_raw_fd(fd) };
    }
    let name = cstring(components.last().unwrap().as_os_str())?;
    if matches!(action, InboxEffect::Read { .. }) {
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let mut file = unsafe { File::from_raw_fd(fd) };
        if !file.metadata()?.is_file() {
            return Err(denied("workspace reads require a regular file"));
        }
        let mut text = String::new();
        file.read_to_string(&mut text)?;
        authorize()?;
        return Ok(json!({"text": text}));
    }
    let InboxEffect::Write { text, .. } = action else {
        unreachable!()
    };
    let mut previous = std::mem::MaybeUninit::<libc::stat>::uninit();
    // No link is followed even when preserving an existing file's permissions.
    let mode = if unsafe {
        libc::fstatat(
            directory.as_raw_fd(),
            name.as_ptr(),
            previous.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    } == 0
    {
        let previous = unsafe { previous.assume_init() };
        if previous.st_mode & libc::S_IFMT != libc::S_IFREG {
            return Err(denied("workspace replacement requires a regular file"));
        }
        previous.st_mode & 0o777
    } else {
        let error = std::io::Error::last_os_error();
        if error.kind() != std::io::ErrorKind::NotFound {
            return Err(error.into());
        }
        0o644
    };
    let temporary = CString::new(format!(".trk-write-{}", uuid::Uuid::new_v4())).unwrap();
    let fd = unsafe {
        libc::openat(
            directory.as_raw_fd(),
            temporary.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    let result = (|| -> Result<Value> {
        file.write_all(text.as_bytes())?;
        if unsafe { libc::fchmod(file.as_raw_fd(), mode) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        file.sync_all()?;
        authorize()?;
        if unsafe {
            libc::renameat(
                directory.as_raw_fd(),
                temporary.as_ptr(),
                directory.as_raw_fd(),
                name.as_ptr(),
            )
        } != 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(json!({"written": true}))
    })();
    if result.is_err() {
        unsafe {
            libc::unlinkat(directory.as_raw_fd(), temporary.as_ptr(), 0);
        }
    }
    result
}

#[cfg(not(unix))]
fn workspace_effect(
    _root: &str,
    _path: &str,
    _action: &InboxEffect,
    _authorize: impl Fn() -> Result<()>,
) -> Result<Value> {
    Err(denied(
        "workspace effects are not supported on this platform",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn expired_final_owner_fence_preserves_destination_and_removes_preparation() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("program");
        std::fs::write(&destination, "original").unwrap();
        std::fs::set_permissions(&destination, std::fs::Permissions::from_mode(0o755)).unwrap();
        let action = InboxEffect::Write {
            path: "program".into(),
            text: "replacement".into(),
        };
        assert!(
            workspace_effect(
                directory.path().to_str().unwrap(),
                "program",
                &action,
                || Err(denied("lease expired during preparation"))
            )
            .is_err()
        );
        assert_eq!(std::fs::read_to_string(&destination).unwrap(), "original");
        assert!(!std::fs::read_dir(directory.path()).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".trk-write-")
        }));
        workspace_effect(
            directory.path().to_str().unwrap(),
            "program",
            &action,
            || Ok(()),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(&destination).unwrap(),
            "replacement"
        );
        assert_eq!(
            std::fs::metadata(&destination)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o755
        );
    }
}
