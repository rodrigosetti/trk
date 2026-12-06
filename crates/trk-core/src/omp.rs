//! Durable omp conversation identity and replaceable, fenced harness instances.

use std::path::Path;

use rusqlite::{OptionalExtension, Transaction, TransactionBehavior, params};
use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{ActorId, Claim, State};
use crate::run::RunRecord;
use crate::store::{Ctx, Store};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OmpBinding {
    pub run_id: String,
    pub project: String,
    pub conversation: String,
    pub cwd: String,
    pub file: Option<String>,
    /// The owned block comes from the canonical Rex run, not another registry.
    pub block: Option<String>,
    pub server_instance: Option<String>,
    pub instance: Option<String>,
    pub socket: Option<String>,
}

/// Fixed launcher operations allowed before omp has registered its instance.
/// None grants a lease, accepts arbitrary writes, or replaces a harness instance.
pub enum OmpLaunch<'a> {
    ReserveRexBinding {
        endpoint: &'a str,
        host_id: &'a str,
        instance_id: &'a str,
    },
    BindRexSession {
        session_id: &'a str,
    },
    PrepareRex {
        binding: &'a crate::rex::RexBinding,
        cwd: &'a str,
    },
    RegisterRex {
        block_id: &'a str,
    },
    RecordRexReply {
        window_id: &'a str,
        block_id: &'a str,
    },
    Failed {
        message: &'a str,
        generation: i64,
        not_launched: bool,
    },
}

struct Registration<'a> {
    run_id: &'a str,
    conversation: &'a str,
    file: &'a str,
    cwd: &'a str,
    block: &'a str,
    server_instance: &'a str,
    instance: &'a str,
    socket: &'a str,
}

fn canonical_uuid(value: &str, kind: &str) -> Result<()> {
    let mut buffer = [0; 36];
    if !uuid::Uuid::try_parse(value)
        .is_ok_and(|id| id.hyphenated().encode_lower(&mut buffer) == value)
    {
        return Err(bad_args(format!("omp {kind} must be a canonical UUID")));
    }
    Ok(())
}

fn canonical_path(value: &str, kind: &str) -> Result<()> {
    let path = Path::new(value);
    if !path.is_absolute() || path.canonicalize()? != path {
        return Err(bad_args(format!(
            "omp {kind} must be a canonical absolute path"
        )));
    }
    Ok(())
}

impl Store {
    /// Perform one fixed launcher operation without lending instance authority
    /// to an arbitrary write closure. The bool reports admission or release.
    pub fn omp_launch(
        &mut self,
        actor: &str,
        run_id: &str,
        operation: OmpLaunch<'_>,
    ) -> Result<bool> {
        let actor = ActorId::parse(actor)?;
        let tx = Transaction::new_unchecked(self.conn(), TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor: Some(actor),
            opts: &self.opts,
            effects_allowed: false,
        };
        let out = ctx.omp_launch_operation(run_id, operation)?;
        drop(ctx);
        tx.commit()?;
        Ok(out)
    }

    /// Register the initial harness callback. Repeating the exact registration
    /// is harmless, but this entry point never replaces a process or server.
    #[allow(clippy::too_many_arguments)]
    pub fn register_omp(
        &mut self,
        actor: &str,
        run_id: &str,
        conversation: &str,
        file: &str,
        cwd: &str,
        block: &str,
        server_instance: &str,
        instance: &str,
        socket: &str,
    ) -> Result<OmpBinding> {
        self.omp_registration(
            actor,
            Registration {
                run_id,
                conversation,
                file,
                cwd,
                block,
                server_instance,
                instance,
                socket,
            },
            false,
        )
    }

    /// Replace an instance only after the caller has verified a trusted native
    /// Rex restore and live omp control socket. Core rechecks immutable identity
    /// and current lineage atomically; this does not restore or renew a claim.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_omp(
        &mut self,
        actor: &str,
        run_id: &str,
        conversation: &str,
        file: &str,
        cwd: &str,
        block: &str,
        server_instance: &str,
        instance: &str,
        socket: &str,
    ) -> Result<OmpBinding> {
        self.omp_registration(
            actor,
            Registration {
                run_id,
                conversation,
                file,
                cwd,
                block,
                server_instance,
                instance,
                socket,
            },
            true,
        )
    }

    fn omp_registration(
        &mut self,
        actor: &str,
        registration: Registration<'_>,
        restored: bool,
    ) -> Result<OmpBinding> {
        let actor = ActorId::parse(actor)?;
        let tx = Transaction::new_unchecked(self.conn(), TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor: Some(actor),
            opts: &self.opts,
            effects_allowed: false,
        };
        // No arbitrary closure, actor creation, lease sweep, renewal or lifecycle
        // writes can use this exception to the ordinary instance fence.
        let out = ctx.register_omp_binding(&registration, restored)?;
        drop(ctx);
        tx.commit()?;
        Ok(out)
    }
}

impl Ctx<'_> {
    fn omp_launch_operation(&self, run_id: &str, operation: OmpLaunch<'_>) -> Result<bool> {
        // A late external reply only fills the original immutable Rex receipt,
        // even after the harness finished; it never restores the ended claim.
        if let OmpLaunch::RecordRexReply {
            window_id,
            block_id,
        } = operation
        {
            let binding = self
                .omp_binding(run_id)?
                .ok_or_else(|| not_found("prepared omp binding", run_id))?;
            self.omp_project(&binding.project)?;
            self.rex_record_reply(run_id, window_id, block_id)?;
            return Ok(true);
        }
        let (run, _) = self.omp_owned_run(run_id)?;
        let binding = run
            .omp
            .as_ref()
            .ok_or_else(|| not_found("prepared omp binding", run_id))?;
        self.omp_project(&binding.project)?;
        if let OmpLaunch::Failed {
            message,
            generation,
            not_launched,
        } = operation
        {
            if run.authority_generation != generation {
                return Err(Error::new(Code::NotPermitted, "stale launch authority"));
            }
            self.run_launch_failed(run_id, message)?;
            if not_launched
                && binding.instance.is_none()
                && matches!(run.phase.as_str(), "reserved" | "launching")
                && run.rex.as_ref().is_none_or(|rex| !rex.registered)
            {
                self.release_claim(&run.issue_id, false, None)?;
                return Ok(true);
            }
            return Ok(false);
        }
        if binding.instance.is_some() || !matches!(run.phase.as_str(), "reserved" | "launching") {
            return Err(Error::new(
                Code::NotPermitted,
                "omp launch admission is no longer pending",
            ));
        }
        match operation {
            OmpLaunch::ReserveRexBinding {
                endpoint,
                host_id,
                instance_id,
            } => self.rex_reserve_binding(endpoint, host_id, instance_id, run_id),
            OmpLaunch::BindRexSession { session_id } => {
                self.rex_bind_session(run_id, session_id)?;
                Ok(true)
            }
            OmpLaunch::PrepareRex {
                binding: rex_binding,
                cwd,
            } => {
                if cwd != binding.cwd {
                    return Err(Error::new(Code::NotPermitted, "omp launch cwd changed"));
                }
                self.rex_prepare(run_id, rex_binding, cwd)
            }
            OmpLaunch::RegisterRex { block_id } => {
                self.rex_register(run_id, block_id)?;
                Ok(true)
            }
            OmpLaunch::RecordRexReply { .. } | OmpLaunch::Failed { .. } => unreachable!(),
        }
    }

    /// Persist expected identity before launching omp. Rex admission may still
    /// be pending; registration must later match its registered owned block.
    pub fn prepare_omp(
        &self,
        run_id: &str,
        project: &str,
        conversation: &str,
        cwd: &str,
    ) -> Result<()> {
        let (run, _) = self.omp_owned_run(run_id)?;
        self.omp_project(project)?;
        canonical_uuid(conversation, "conversation")?;
        canonical_path(cwd, "cwd")?;
        if run.rex.as_ref().is_some_and(|rex| rex.cwd != cwd) {
            return Err(Error::new(
                Code::NotPermitted,
                "omp cwd differs from its Rex run",
            ));
        }
        if let Some(previous) = run.omp {
            if previous.project != project
                || previous.conversation != conversation
                || previous.cwd != cwd
            {
                return Err(Error::new(
                    Code::NotPermitted,
                    "omp launch identity is immutable",
                ));
            }
            return Ok(());
        }
        if !matches!(run.phase.as_str(), "reserved" | "launching") {
            return Err(Error::new(
                Code::InvalidState,
                "omp identity must be prepared before launch",
            ));
        }
        self.conn.execute(
            "INSERT INTO omp_run (run_id, project, conversation, cwd) VALUES (?1, ?2, ?3, ?4)",
            params![run_id, project, conversation, cwd],
        )?;
        Ok(())
    }

    pub fn omp_binding(&self, run_id: &str) -> Result<Option<OmpBinding>> {
        Ok(self
            .conn
            .query_row(
                "SELECT o.run_id, o.project, o.conversation, o.cwd, o.file, x.block_id,
                    o.server_instance, o.instance, o.socket
             FROM omp_run o LEFT JOIN rex_run x ON x.run_id = o.run_id WHERE o.run_id = ?1",
                [run_id],
                |row| {
                    Ok(OmpBinding {
                        run_id: row.get(0)?,
                        project: row.get(1)?,
                        conversation: row.get(2)?,
                        cwd: row.get(3)?,
                        file: row.get(4)?,
                        block: row.get(5)?,
                        server_instance: row.get(6)?,
                        instance: row.get(7)?,
                        socket: row.get(8)?,
                    })
                },
            )
            .optional()?)
    }

    fn omp_project(&self, project: &str) -> Result<()> {
        canonical_path(project, "project directory")?;
        let database_project = self
            .conn
            .path()
            .and_then(|path| Path::new(path).parent())
            .ok_or_else(|| Error::new(Code::NotPermitted, "omp requires a project database"))?
            .canonicalize()?;
        if database_project != Path::new(project) {
            return Err(Error::new(
                Code::NotPermitted,
                "omp project differs from the run database",
            ));
        }
        Ok(())
    }

    fn omp_owned_run(&self, run_id: &str) -> Result<(RunRecord, Claim)> {
        let run = self.run_record(run_id)?;
        if run.actor != self.actor_str() || run.harness.as_deref() != Some("omp") {
            return Err(Error::new(
                Code::NotPermitted,
                "only the owning omp harness may bind this run",
            ));
        }
        if run.ended_at.is_some() {
            return Err(Error::new(Code::NotPermitted, "omp run has ended"));
        }
        let claim = self.session_claim(&run.issue_id)?.ok_or_else(|| {
            Error::new(Code::NotPermitted, "omp run has no active or waiting claim")
        })?;
        self.guard_run_claim(&claim)?;
        if claim.actor != run.actor || claim.run_id.as_deref() != Some(run_id) {
            return Err(Error::new(
                Code::NotPermitted,
                "omp run no longer owns the session claim",
            ));
        }
        let state = self.issue(&run.issue_id)?.state;
        let waiting = claim.released_at.is_some();
        if (waiting && (state != State::Waiting || run.phase != "waiting"))
            || (!waiting && state != State::Claimed)
            || (!waiting
                && claim
                    .lease_until
                    .as_deref()
                    .is_some_and(|until| until < self.ts().as_str()))
        {
            return Err(Error::new(
                Code::NotPermitted,
                "omp run has no current active or waiting lineage",
            ));
        }
        Ok((run, claim))
    }

    fn register_omp_binding(
        &self,
        registration: &Registration<'_>,
        restored: bool,
    ) -> Result<OmpBinding> {
        let r = registration;
        canonical_uuid(r.instance, "instance")?;
        canonical_path(r.file, "session file")?;
        if !Path::new(r.socket).is_absolute() || r.server_instance.trim().is_empty() {
            return Err(bad_args(
                "omp requires an absolute control socket and nonempty Rex server instance",
            ));
        }
        if self
            .opts
            .omp_instance
            .as_deref()
            .is_some_and(|instance| instance != r.instance)
        {
            return Err(Error::new(
                Code::NotPermitted,
                "omp callback instance differs from the caller",
            ));
        }
        let (run, claim) = self.omp_owned_run(r.run_id)?;
        let previous = run
            .omp
            .ok_or_else(|| not_found("prepared omp binding", r.run_id))?;
        self.omp_project(&previous.project)?;
        let rex = run
            .rex
            .as_ref()
            .ok_or_else(|| Error::new(Code::NotPermitted, "omp run has no Rex admission"))?;
        if previous.conversation != r.conversation
            || previous.cwd != r.cwd
            || rex.cwd != r.cwd
            || !rex.registered
            || rex.block_id.as_deref() != Some(r.block)
            || run.terminal.as_deref() != Some(r.block)
            || claim.terminal.as_deref() != Some(r.block)
            || previous.file.as_deref().is_some_and(|file| file != r.file)
        {
            return Err(Error::new(
                Code::NotPermitted,
                "omp callback differs from its immutable run and Rex identity",
            ));
        }
        if restored && previous.instance.is_none() {
            return Err(Error::new(
                Code::NotPermitted,
                "native restore requires an original omp registration",
            ));
        }
        if !restored
            && (rex.instance_id != r.server_instance
                || previous
                    .instance
                    .as_deref()
                    .is_some_and(|instance| instance != r.instance)
                || previous
                    .socket
                    .as_deref()
                    .is_some_and(|socket| socket != r.socket)
                || previous
                    .server_instance
                    .as_deref()
                    .is_some_and(|server| server != r.server_instance))
        {
            return Err(Error::new(
                Code::NotPermitted,
                "omp instance replacement requires verified native restore",
            ));
        }
        if previous.instance.as_deref() == Some(r.instance) {
            if previous.socket.as_deref() != Some(r.socket)
                || previous.server_instance.as_deref() != Some(r.server_instance)
                || rex.instance_id != r.server_instance
            {
                return Err(Error::new(
                    Code::NotPermitted,
                    "a registered omp instance cannot change its socket or server",
                ));
            }
            return Ok(previous);
        }
        if restored && previous.server_instance.as_deref() == Some(r.server_instance) {
            return Err(Error::new(
                Code::NotPermitted,
                "native restore requires a replacement Rex server instance",
            ));
        }
        let consumed: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM omp_instance WHERE run_id = ?1 AND instance = ?2)",
            params![r.run_id, r.instance],
            |row| row.get(0),
        )?;
        if consumed {
            return Err(Error::new(
                Code::NotPermitted,
                "a superseded omp instance cannot be restored",
            ));
        }
        if previous.instance.is_none() {
            self.rex_started(r.run_id)?;
        }
        if restored {
            self.conn.execute(
                "UPDATE rex_binding SET instance_id = ?1 WHERE endpoint = ?2 AND host_id = ?3
                 AND session_id = ?4 AND instance_id = ?5",
                params![
                    r.server_instance,
                    rex.endpoint,
                    rex.host_id,
                    rex.session_id,
                    rex.instance_id
                ],
            )?;
            self.conn.execute(
                "UPDATE rex_run SET instance_id = ?2 WHERE run_id = ?1",
                params![r.run_id, r.server_instance],
            )?;
        }
        self.conn.execute(
            "INSERT INTO omp_instance (run_id, instance) VALUES (?1, ?2)",
            params![r.run_id, r.instance],
        )?;
        self.conn.execute(
            "UPDATE omp_run SET file = ?2, instance = ?3, socket = ?4, server_instance = ?5
             WHERE run_id = ?1",
            params![r.run_id, r.file, r.instance, r.socket, r.server_instance],
        )?;
        self.omp_binding(r.run_id)?
            .ok_or_else(|| not_found("omp binding", r.run_id))
    }

    /// Validate a managed command before any database or filesystem mutation.
    /// Waiting lineage remains eligible for notes and explicit resume, but this
    /// never restores or renews its released claim.
    pub fn verify_omp_authority(&self, run_id: &str, instance: &str) -> Result<()> {
        if self.actor.is_none() {
            return Err(Error::new(
                Code::NotPermitted,
                "omp authority requires its actor",
            ));
        }
        let (run, _) = self.omp_owned_run(run_id)?;
        let binding = run
            .omp
            .ok_or_else(|| Error::new(Code::NotPermitted, "run has no prepared omp authority"))?;
        self.omp_project(&binding.project)?;
        if binding.instance.as_deref() != Some(instance)
            || self
                .opts
                .omp_instance
                .as_deref()
                .is_some_and(|expected| expected != instance)
        {
            return Err(Error::new(Code::NotPermitted, "missing or stale omp instance authority")
                .with_hint("use the currently registered omp session; reconnect through a verified native Rex restore"));
        }
        Ok(())
    }

    pub(crate) fn guard_omp_write(&self) -> Result<()> {
        let binding: Option<String> = self
            .conn
            .query_row(
                "SELECT o.run_id FROM omp_run o JOIN run r ON r.id = o.run_id
             WHERE r.actor = ?1 OR o.run_id = ?2
             ORDER BY (o.run_id = ?2) DESC, r.rowid DESC LIMIT 1",
                params![
                    self.actor_str(),
                    self.opts
                        .run_authority
                        .as_ref()
                        .map(|authority| &authority.run_id)
                ],
                |row| row.get(0),
            )
            .optional()?;
        let Some(run_id) = binding else {
            if self.opts.omp_instance.is_some() {
                return Err(Error::new(
                    Code::NotPermitted,
                    "omp instance has no registered authority for this actor",
                ));
            }
            return Ok(());
        };
        let instance = self.opts.omp_instance.as_deref().ok_or_else(|| {
            Error::new(Code::NotPermitted, "missing omp instance authority")
                .with_hint("use the currently registered omp session; reconnect through a verified native Rex restore")
        })?;
        self.verify_omp_authority(&run_id, instance)
    }
}
