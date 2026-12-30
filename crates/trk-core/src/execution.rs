//! Durable effect ownership. Admission, watcher intent and heartbeat are not
//! execution credentials. All mutations below run inside `Store::write` (IMMEDIATE).
use std::collections::BTreeSet;

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::config_v2::gates::GateRequirements;
use crate::model::Claim;
use crate::system::{hostname, process_identity};
use crate::waits::{AcceptedWait, WaitPayload};
use crate::{Code, Ctx, Error, Result};

mod contract;
use contract::GateClass;

/// Read-only scheduling hint. Reservation derives the keys again from current
/// state inside the write transaction; this is never an execution credential.
pub struct GateRequest {
    pub timer: bool,
    pub pool: Option<String>,
    pub locks_defaulted: bool,
    pub resources: BTreeSet<String>,
}

impl GateRequest {
    /// Derive the scheduling requirements of a pinned gate.
    ///
    /// # Errors
    /// Rejects manual waits, invalid lock policies and missing or inconsistent
    /// resource identities. Propagates embedded contract resolution errors.
    pub fn new(id: &str, wait: &AcceptedWait) -> Result<Self> {
        let mut resources = BTreeSet::from([format!("issue:{id}")]);
        wait_keys(&mut resources, wait);
        let (pool, locks_defaulted) = gate_keys(&mut resources, wait)?;
        Ok(Self {
            timer: pool.is_none()
                && !locks_defaulted
                && contract::classify(wait)? == GateClass::Timer,
            pool,
            locks_defaulted,
            resources,
        })
    }
}

/// Bind only from the immutable snapshot. Neither a caller's parameter nor a
/// replacement declaration can choose the identity of a running reservation.
fn gate_keys(keys: &mut BTreeSet<String>, wait: &AcceptedWait) -> Result<(Option<String>, bool)> {
    let WaitPayload::Gated { gate } = &wait.payload else {
        return Err(lost());
    };
    let repository = || {
        let repo = wait.repository.as_ref().ok_or_else(lost)?;
        if gate.context["git_identity"] != repo.checkout.git_identity
            || gate.context["repository_id"] != repo.id
        {
            return Err(lost());
        }
        Ok(format!("repository:{}", repo.checkout.git_identity))
    };
    if landing(wait) {
        keys.insert(repository()?);
    }
    let Some(policy) = wait.obligations.get("requirements") else {
        // Never infer an opt-in from today's manifest, gate name or argv.
        let pool = match contract::classify(wait)? {
            GateClass::Build => Some("build"),
            GateClass::Github => Some("github"),
            GateClass::Production => Some("production"),
            GateClass::Timer => None,
            GateClass::Exclusive => {
                keys.insert("global".into());
                return Ok((None, true));
            }
        };
        return Ok((pool.map(str::to_owned), false));
    };
    let requirements = GateRequirements::deserialize(policy).map_err(|e| {
        Error::new(
            Code::InvalidState,
            format!("invalid accepted gate locks: {e}"),
        )
    })?;
    for lock in requirements.locks {
        let key = match lock.as_str() {
            "repository" if landing(wait) => continue,
            "repository" => repository()?,
            "worktree" => {
                let identity = gate.context["worktree_identity"]
                    .as_str()
                    .ok_or_else(lost)?;
                format!("{}/worktree:{identity}", repository()?)
            }
            "base" => {
                let base = gate.context["base"].as_str().ok_or_else(lost)?;
                let branch = base.strip_prefix("refs/heads/").unwrap_or(base);
                format!("{}/base:{branch}", repository()?)
            }
            literal => literal.to_owned(),
        };
        keys.insert(key);
    }
    Ok((
        requirements.pool.map(|n| n.as_str().to_owned()),
        requirements.locks_defaulted,
    ))
}

/// The scheduler, its FIFO drain barrier and the durable transaction must
/// agree. Siblings don't exclude each other; a repository excludes both kinds
/// of child. Only a repository key has a hierarchy (never a terminal name).
#[must_use]
pub fn conflicts(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    conflict_key(a, b).is_some()
}

pub(crate) fn conflict_key<'a>(
    a: &'a BTreeSet<String>,
    b: &'a BTreeSet<String>,
) -> Option<&'a str> {
    fn parent<'a>(children: &'a BTreeSet<String>, parents: &BTreeSet<String>) -> Option<&'a str> {
        children.iter().find_map(|key| {
            let (repo, _) = key.split_once('/')?;
            (repo.starts_with("repository:") && parents.contains(repo)).then_some(repo)
        })
    }
    if a.is_empty() || b.is_empty() {
        return None;
    }
    if a.contains("global") || b.contains("global") {
        return Some("global");
    }
    a.intersection(b)
        .next()
        .map(String::as_str)
        .or_else(|| parent(a, b))
        .or_else(|| parent(b, a))
}

fn wait_keys(keys: &mut BTreeSet<String>, wait: &AcceptedWait) {
    keys.insert(format!("wait:{}", wait.wait_id));
    if let Some(claim) = &wait.original_claim {
        session(keys, claim);
    }
}

fn landing(wait: &AcceptedWait) -> bool {
    matches!(&wait.payload, WaitPayload::Gated { gate }
        if gate.handler["brokers"].get("branch:land").is_some())
        || wait.obligations["permissions"]
            .as_array()
            .is_some_and(|p| p.iter().any(|v| v == "branch:land"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Gate,
    Resume,
    Send,
    Gc,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Owner {
    pub kind: Kind,
    pub host: String,
    pub pid: i64,
    pub birth: String,
    pub started_at: String,
    pub wait_id: Option<String>,
    pub revision: i64,
    pub policy: Option<String>,
    pub resources: BTreeSet<String>,
    pub landing: bool,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Execution {
    pub generation: i64,
    pub execution_id: String,
    pub issue_id: String,
    #[serde(flatten)]
    pub owner: Owner,
    pub phase: String,
    pub attempt_id: Option<String>,
    pub claim_id: Option<i64>,
    pub pgid: Option<i64>,
    pub child_birth: Option<String>,
}

fn lost() -> Error {
    Error::new(
        Code::InvalidState,
        "queue execution ownership or accepted policy changed",
    )
}

fn policy(wait: &AcceptedWait) -> Result<String> {
    Ok(data_encoding::HEXLOWER.encode(&Sha256::digest(serde_json::to_vec(wait)?)))
}

fn session(keys: &mut BTreeSet<String>, claim: &Claim) {
    if let Some(run) = &claim.run_id {
        keys.insert(format!("run:{run}"));
    }
    if let Some(terminal) = &claim.terminal {
        // Launcher aliases and old claims can refer to the same terminal.
        keys.insert(format!("session:{terminal}"));
    }
}

impl Ctx<'_> {
    /// Read all durable execution reservations in generation order.
    ///
    /// # Errors
    /// Fails if the database version or reservations cannot be read, or an owner cannot be decoded.
    pub fn executions(&self) -> Result<Vec<Execution>> {
        // Read-only observers of a pre-reservation installation never migrate it.
        if self
            .conn
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?
            < 31
        {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare("SELECT generation,execution_id,issue_id,owner,phase,attempt_id,claim_id,pgid,child_birth FROM queue_execution ORDER BY generation")?;
        let mut rows = stmt.query([])?;
        let mut active = Vec::new();
        while let Some(r) = rows.next()? {
            active.push(Execution {
                generation: r.get(0)?,
                execution_id: r.get(1)?,
                issue_id: r.get(2)?,
                owner: serde_json::from_str(&r.get::<_, String>(3)?)?,
                phase: r.get(4)?,
                attempt_id: r.get(5)?,
                claim_id: r.get(6)?,
                pgid: r.get(7)?,
                child_birth: r.get(8)?,
            });
        }
        Ok(active)
    }

    fn session_resources(
        &self,
        id: &str,
        kind: Kind,
        wait: Option<&AcceptedWait>,
    ) -> Result<BTreeSet<String>> {
        let mut resources = BTreeSet::from([format!("issue:{id}")]);
        if let Some(wait) = wait {
            wait_keys(&mut resources, wait);
        }
        if kind == Kind::Gc {
            for claim in self.claims(id)? {
                session(&mut resources, &claim);
            }
        } else if let Some(claim) = self.session_claim(id)? {
            session(&mut resources, &claim);
        }
        Ok(resources)
    }

    // Sends and reconciliation fences survive queue lock acquisition. Use
    // the same keys as reservation, including aliases for the same terminal.
    pub(crate) fn resume_fenced(&self, id: &str, held: &[Execution]) -> Result<bool> {
        let wait = self.accepted_wait(id)?;
        let keys = self.session_resources(id, Kind::Resume, wait.as_ref())?;
        Ok(held.iter().any(|e| {
            (e.owner.kind == Kind::Send || e.phase == "reconcile")
                && conflicts(&e.owner.resources, &keys)
        }))
    }

    /// Only the accepted capability policy and stored identities supply keys.
    /// An explicit wait is mandatory for gates. Legacy manual waits may lack one.
    ///
    /// # Errors
    /// Returns `Busy` for conflicting reservations. Rejects stale policies,
    /// unresolvable identities or resources, and propagates database errors.
    pub fn reserve_execution(
        &self,
        id: &str,
        kind: Kind,
        expected: Option<&AcceptedWait>,
    ) -> Result<Execution> {
        let issue = self.issue(id)?;
        // A v30 pass can have no execution record at all. A direct send
        // doesn't take admission and must not race an unclassified owner.
        if kind == Kind::Send
            && self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM check_lock l WHERE NOT EXISTS (
                SELECT 1 FROM queue_execution e WHERE json_extract(e.owner,'$.pid')=l.pid
                AND json_extract(e.owner,'$.host')=l.host
                AND json_extract(e.owner,'$.kind') <> 'send' AND phase <> 'reconcile'))",
                [],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Error::new(
                Code::Busy,
                "waiting queue owner has no execution identity",
            ));
        }
        let mut is_landing = false;
        let wait = self.accepted_wait(id)?;
        if let Some(expected) = expected
            && wait.as_ref().map(policy).transpose()? != Some(policy(expected)?)
        {
            return Err(lost());
        }
        let mut resources = self.session_resources(id, kind, wait.as_ref())?;
        if kind == Kind::Gate {
            let wait = expected.ok_or_else(lost)?;
            gate_keys(&mut resources, wait)?;
            is_landing = landing(wait);
            if is_landing && wait.repository.as_ref().map(|r| &r.id) != issue.repository_id.as_ref()
            {
                return Err(lost());
            }
        }
        if is_landing || kind == Kind::Gc {
            if let Some(repo) = &issue.repository_id {
                let checkout = self.repository(repo)?.checkout;
                if is_landing
                    && expected
                        .and_then(|w| w.repository.as_ref())
                        .is_none_or(|r| r.checkout != checkout)
                {
                    return Err(lost());
                }
                resources.insert(format!("repository:{}", checkout.git_identity));
            } else if is_landing {
                return Err(lost());
            }
        }
        let pid = i64::from(std::process::id());
        let owner = Owner {
            kind,
            pid,
            host: hostname().ok_or_else(lost)?.into(),
            birth: process_identity(pid).ok_or_else(lost)?.birth,
            started_at: jiff::Timestamp::now().to_string(),
            wait_id: wait.as_ref().map(|w| w.wait_id.clone()),
            revision: match &wait {
                Some(w) => w.revision,
                None => self.issue_revision(id)?,
            },
            policy: wait.as_ref().map(policy).transpose()?,
            resources,
            landing: is_landing,
        };
        self.acquire_execution(id, owner)
    }

    fn acquire_execution(&self, id: &str, owner: Owner) -> Result<Execution> {
        // Check the complete set before changing anything, even on handoff.
        let mut handoff = None;
        for held in self.executions()? {
            if held.can_handoff(id, owner.landing, owner.policy.as_deref(), &owner.resources) {
                handoff = Some(held);
            } else if conflicts(&held.owner.resources, &owner.resources) {
                return Err(Error::new(Code::Busy, "queue resources are reserved")
                    .with_detail("holder", json!(held))
                    .with_hint(
                        "inspect `trk queue list --json`; never replay an uncertain delivery",
                    ));
            }
        }
        let phase = if let Some(previous) = handoff {
            previous.remove(self)?;
            // A second crash before the recovery child starts must keep the fence.
            "running"
        } else {
            "reserved"
        };
        let execution_id = uuid::Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO queue_execution(execution_id,issue_id,owner,phase) VALUES (?1,?2,?3,?4)",
            params![execution_id, id, serde_json::to_string(&owner)?, phase],
        )?;
        Ok(Execution {
            generation: self.conn.last_insert_rowid(),
            execution_id,
            issue_id: id.into(),
            owner,
            phase: phase.into(),
            attempt_id: None,
            claim_id: None,
            pgid: None,
            child_birth: None,
        })
    }

    /// A branch broker can publish from inside its process group. Do not
    /// invalidate that authorization underneath it, even after coordinator loss.
    pub(crate) fn guard_publication(&self, id: &str) -> Result<()> {
        if self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM queue_execution WHERE issue_id=?1
            AND json_extract(owner,'$.landing') AND phase IN ('reserved','running','reconcile'))",
            [id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Error::new(
                Code::Busy,
                "branch publication is reserved; reconcile the accepted gate first",
            )
            .with_issue(id));
        }
        Ok(())
    }

    /// Probe liveness before entering this transaction; compare the entire
    /// inspected snapshot, including child evidence, before releasing anything.
    ///
    /// # Errors
    /// Rejects unauthorized human recovery, changed ownership and automatic
    /// recovery of uncertain effects. Propagates storage errors.
    pub fn recover_execution(&self, expected: &Execution, human: bool) -> Result<()> {
        if human && self.actor()?.is_agent() {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may unlock queue executions",
            ));
        }
        if !self.executions()?.contains(expected) {
            return Err(lost());
        }
        if human {
            self.event(Some(&expected.issue_id), "note", json!({
                "body": format!("Human inspected interrupted queue execution {} ({}); no effects replayed.", expected.execution_id, expected.phase),
                "execution_unlock": expected,
            }))?;
        } else if expected.uncertain() || expected.phase == "reconcile" {
            return Err(lost());
        }
        expected.retire(self)
    }
}

impl Execution {
    fn can_handoff(
        &self,
        id: &str,
        landing: bool,
        policy: Option<&str>,
        keys: &BTreeSet<String>,
    ) -> bool {
        // Recovery may strengthen a prior binary's fences, never drop keys.
        self.phase == "reconcile"
            && landing
            && self.issue_id == id
            && self.owner.policy.as_deref() == policy
            && self.owner.resources.is_subset(keys)
    }

    pub(crate) fn reconciles(
        &self,
        id: &str,
        wait: &AcceptedWait,
        keys: &BTreeSet<String>,
    ) -> Result<bool> {
        Ok(self.phase == "reconcile"
            && self.issue_id == id
            && self.can_handoff(id, landing(wait), Some(&policy(wait)?), keys))
    }

    #[must_use]
    pub fn uncertain(&self) -> bool {
        matches!(self.phase.as_str(), "delivering" | "replacing" | "cleanup")
    }

    /// Verify this process still owns the exact reservation.
    ///
    /// # Errors
    /// Fails if the process identity or durable ownership no longer matches,
    /// the execution needs reconciliation or the reservation cannot be read.
    pub fn verify(&self, c: &Ctx<'_>) -> Result<()> {
        if self.owner.pid != i64::from(std::process::id())
            || hostname() != Some(self.owner.host.as_str())
            || process_identity(self.owner.pid).is_none_or(|p| p.birth != self.owner.birth)
            || !c.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM queue_execution WHERE generation=?1
                 AND execution_id=?2 AND issue_id=?3 AND owner=?4 AND phase <> 'reconcile')",
                params![
                    self.generation,
                    self.execution_id,
                    self.issue_id,
                    serde_json::to_string(&self.owner)?
                ],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(lost());
        }
        Ok(())
    }

    /// Check whether the verified reservation still covers the accepted policy.
    ///
    /// # Errors
    /// Propagates ownership verification, wait lookup and policy encoding errors.
    pub fn current(&self, c: &Ctx<'_>) -> Result<bool> {
        self.verify(c)?;
        let wait = c.accepted_wait(&self.issue_id)?;
        if wait.as_ref().map(policy).transpose()? == self.owner.policy {
            return Ok(true);
        }
        // A gate may already be running when its launcher binds a terminal.
        // Keep its observation only if its exact, immutable acceptance still
        // matches. Delivery to the new address needs a fresh reservation.
        if self.owner.kind == Kind::Gate
            && let Some(wait) = wait
            && Some(&wait.wait_id) == self.owner.wait_id.as_ref()
        {
            return Ok(Some(policy(&c.wait_snapshot(&wait.wait_id)?)?) == self.owner.policy);
        }
        Ok(false)
    }

    /// Require both current ownership and an unchanged accepted policy.
    ///
    /// # Errors
    /// Fails if ownership or the policy changed or cannot be verified.
    pub fn require_current(&self, c: &Ctx<'_>) -> Result<()> {
        if !self.current(c)? {
            return Err(lost());
        }
        Ok(())
    }

    /// Update the phase and optionally bind it to a claim.
    ///
    /// # Errors
    /// Fails on lost ownership, a registered child group or a database error.
    pub fn phase(&self, c: &Ctx<'_>, phase: &str, claim: Option<i64>) -> Result<()> {
        self.verify(c)?;
        if c.conn.execute(
            "UPDATE queue_execution SET phase=?2,claim_id=coalesce(?3,claim_id)
             WHERE generation=?1 AND pgid IS NULL",
            params![self.generation, phase, claim],
        )? != 1
        {
            return Err(lost());
        }
        Ok(())
    }

    /// Bind a gate attempt to its child process group before execution.
    ///
    /// # Errors
    /// Rejects stale ownership or policy, incompatible phases, an existing
    /// child or a different attempt. Propagates storage errors.
    pub fn authorize(
        &self,
        c: &Ctx<'_>,
        attempt: &str,
        child: &crate::system::ProcessIdentity,
    ) -> Result<()> {
        self.require_current(c)?;
        if c.conn.execute(
            "UPDATE queue_execution SET phase='running',attempt_id=?2,pgid=?3,child_birth=?4
            WHERE generation=?1 AND phase IN ('reserved','running') AND pgid IS NULL AND (attempt_id IS NULL OR attempt_id=?2)",
            params![self.generation, attempt, child.pid, child.birth],
        )? != 1
        {
            return Err(lost());
        }
        Ok(())
    }

    /// Remove the matching process group after the child stops.
    ///
    /// # Errors
    /// Fails on lost ownership, a different registered group or a database error.
    pub fn child_stopped(&self, c: &Ctx<'_>, pgid: i64) -> Result<()> {
        self.verify(c)?;
        // An authorization refusal leaves the barrier child unregistered.
        if c.conn.execute("UPDATE queue_execution SET pgid=NULL,child_birth=NULL WHERE generation=?1 AND (pgid IS NULL OR pgid=?2)",
            params![self.generation,pgid])? != 1 { return Err(lost()); }
        Ok(())
    }

    /// Retire a completed reservation, retaining a fence for interrupted landings.
    ///
    /// # Errors
    /// Fails on lost ownership, a registered child, an uncertain effect or a database error.
    pub fn release(&self, c: &Ctx<'_>) -> Result<()> {
        self.verify(c)?;
        let current = c
            .executions()?
            .into_iter()
            .find(|e| e.generation == self.generation)
            .ok_or_else(lost)?;
        if current.pgid.is_some() || current.uncertain() {
            return Err(lost());
        }
        current.retire(c)
    }

    fn retire(&self, c: &Ctx<'_>) -> Result<()> {
        if self.owner.landing && self.phase == "running" {
            c.conn.execute("UPDATE queue_execution SET phase='reconcile',pgid=NULL,child_birth=NULL WHERE generation=?1", [self.generation])?;
            return Ok(());
        }
        self.remove(c)
    }

    fn remove(&self, c: &Ctx<'_>) -> Result<()> {
        if c.conn.execute(
            "DELETE FROM queue_execution WHERE generation=?1 AND execution_id=?2",
            params![self.generation, self.execution_id],
        )? != 1
        {
            return Err(lost());
        }
        Ok(())
    }
    /// Authorization belongs to the restored claim, not just the issue. An
    /// acknowledgement may arrive after the session has already acted.
    ///
    /// # Errors
    /// Fails unless the reservation owns the delivery phase and its claim is
    /// still applicable. Propagates claim lookup and child registration errors.
    pub fn delivery(
        &self,
        c: &Ctx<'_>,
        child: Option<&crate::system::ProcessIdentity>,
    ) -> Result<()> {
        self.verify(c)?;
        let id = &self.issue_id;
        let claim: Option<i64> = c.conn.query_row(
            "SELECT claim_id FROM queue_execution WHERE generation=?1 AND phase IN ('delivering','replacing') AND pgid IS NULL",
            [self.generation], |r| r.get(0))?;
        if let Some(claim) = claim {
            let current = if self.owner.kind == Kind::Send {
                c.session_claim(id)?
            } else {
                c.active_claim(id)?
            };
            if current.is_none_or(|active| active.id != claim) {
                return Err(lost());
            }
        } else if !c.issue(id)?.is_closed() {
            return Err(lost());
        }
        if let Some(child) = child {
            c.conn.execute(
                "UPDATE queue_execution SET pgid=?2,child_birth=?3 WHERE generation=?1",
                params![self.generation, child.pid, child.birth],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;
    use crate::ops::NewIssue;
    use std::sync::Barrier;

    const ACTOR: &str = "human:test@example.invalid";

    #[test]
    fn opposite_order_sets_are_atomic_and_a_stale_generation_cannot_release_the_winner() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut store = Store::install(&path, crate::StoreOpts::default()).unwrap();
        let [first_issue, second_issue, independent_issue, blocked_issue] = ["a", "b", "c", "d"]
            .map(|title| {
                store
                    .write(ACTOR, false, |c| {
                        c.create(NewIssue {
                            title: title.into(),
                            ..Default::default()
                        })
                    })
                    .unwrap()
            });
        let owner = |keys: &[&str]| {
            let pid = i64::from(std::process::id());
            Owner {
                kind: Kind::Send,
                pid,
                host: hostname().unwrap().into(),
                birth: process_identity(pid).unwrap().birth,
                started_at: jiff::Timestamp::now().to_string(),
                wait_id: None,
                revision: 1,
                policy: None,
                landing: false,
                resources: keys.iter().map(ToString::to_string).collect(),
            }
        };
        let start = Barrier::new(2);
        let contend = |id: &str, keys: &[&str]| {
            let mut db = Store::open(&path, crate::StoreOpts::default()).unwrap();
            start.wait();
            db.write(ACTOR, false, |c| c.acquire_execution(id, owner(keys)))
        };
        let winner = std::thread::scope(|scope| {
            let first = scope.spawn(|| contend(&first_issue, &["a", "repo", "session"]));
            let second = contend(&second_issue, &["b", "session", "repo"]);
            match (first.join().unwrap(), second) {
                (Ok(winner), Err(e)) | (Err(e), Ok(winner)) => {
                    assert_eq!(e.code(), Code::Busy);
                    winner
                }
                results => panic!("expected one owner, got {results:?}"),
            }
        });
        let free = if winner.issue_id == first_issue {
            "b"
        } else {
            "a"
        };
        let independent = store
            .write(ACTOR, false, |ctx| {
                ctx.acquire_execution(&independent_issue, owner(&[free]))
            })
            .unwrap();
        for key in ["session", "repo", "global"] {
            assert_eq!(
                store
                    .write(ACTOR, false, |ctx| ctx
                        .acquire_execution(&blocked_issue, owner(&[key])))
                    .unwrap_err()
                    .code(),
                Code::Busy
            );
        }
        store
            .write(ACTOR, false, |ctx| winner.release(ctx))
            .unwrap();
        let next = store
            .write(ACTOR, false, |ctx| {
                ctx.acquire_execution(&winner.issue_id, owner(&["repo"]))
            })
            .unwrap();
        assert!(next.generation > winner.generation);
        assert!(
            store
                .write(ACTOR, false, |ctx| winner.release(ctx))
                .is_err()
        );
        store
            .write(ACTOR, false, |ctx| {
                independent.release(ctx)?;
                next.verify(ctx)?;
                next.release(ctx)?;
                let global = ctx.acquire_execution(&independent_issue, owner(&["global"]))?;
                assert_eq!(
                    ctx.acquire_execution(&blocked_issue, owner(&["other"]))
                        .unwrap_err()
                        .code(),
                    Code::Busy
                );
                global.phase(ctx, "delivering", None)?;
                assert!(ctx.recover_execution(&global, true).is_err());
                assert!(global.release(ctx).is_err());
                global.phase(ctx, "finished", None)?;
                global.release(ctx)?;
                assert_eq!(ctx.executions()?, Vec::<Execution>::new());
                Ok(())
            })
            .unwrap();
    }
}
