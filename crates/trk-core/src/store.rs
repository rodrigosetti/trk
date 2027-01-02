//! `Store`: the only code that writes to the database.
//!
//! Every mutating command is one `BEGIN IMMEDIATE` transaction. Ordinary
//! writes expire leases before validating and writing; worker cleanup preserves
//! leases and ownership. Reads use deferred transactions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::{Value, json};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{ActorId, BlockerMode, Claim, Edge, Event, Issue, Link, OnPass, State, fmt_ts};

pub const ISSUE_COLS: &str = "i.id, i.state, i.title, i.description, \
     i.priority, i.type, i.close_reason, i.waiting_reason, i.check_interval, \
     i.next_check_at, i.last_check_at, i.wait_cwd, i.created_by, i.created_at, \
     i.updated_at, i.closed_at, i.wake_count, i.epic, i.waiting_on_pass, i.blocker_mode, i.difficulty, i.content, i.tags, i.repository_id";

#[derive(Debug, Clone)]
pub struct StoreOpts {
    /// Installation limits, never a repository's replacement declaration.
    pub queue: crate::config::CheckSection,
    /// Fixed clock for tests (`TRK_NOW`).
    pub now: Option<jiff::Timestamp>,
    /// Lease given to agent claims and renewed on each write.
    pub agent_lease: jiff::SignedDuration,
    /// Time between condition runs for a waiting issue that does not set its own.
    pub check_interval: jiff::SignedDuration,
    /// Maximum failed-condition wakes per session; zero disables waking.
    pub max_wakes: u32,
    /// Allow the original waiting session without a condition to report a human chat reply.
    pub chat_resume: bool,
    /// Installation-wide worker slots; None applies only per-worker limits.
    pub worker_capacity: Option<usize>,
    /// Resolve the original worker's current limit, never the issue's overlay.
    pub worker_limits: std::sync::Arc<dyn crate::worker::WorkerLimits>,
    /// Installed launchers usable by automatic wake routing; None skips admission checks.
    pub routable_launchers: Option<Vec<String>>,
    /// Override from the selected checkout, used only to allocate new repository IDs.
    pub issue_prefix: Option<crate::config_v2::settings::IssuePrefix>,
    /// Type assigned to issues created without an explicit type.
    pub default_type: String,
    /// Active catalog types accepted on create and type edits, not historical reads.
    pub known_types: Vec<String>,
    /// Configured tag names and their descriptions; existing memberships remain
    /// readable when a definition is removed.
    pub tags: BTreeMap<String, String>,
    /// None retains legacy creation rules. In fields mode, the catalog supplies
    /// only active types and their effective field lists/provenance. This is a
    /// write-validation input, never a source for historical reads.
    pub type_fields: Option<std::collections::BTreeMap<String, crate::content::FieldList>>,
    /// Optional managed-session authority; manual and legacy callers omit it.
    pub run_authority: Option<crate::run::RunAuthority>,
}

impl Default for StoreOpts {
    fn default() -> Self {
        StoreOpts {
            queue: crate::config::CheckSection::default(),
            now: None,
            agent_lease: jiff::SignedDuration::from_mins(30),
            check_interval: jiff::SignedDuration::from_mins(5),
            max_wakes: 5,
            chat_resume: true,
            worker_capacity: None,
            worker_limits: std::sync::Arc::new(1usize),
            routable_launchers: None,
            issue_prefix: None,
            default_type: crate::seed::DEFAULT_TYPE.into(),
            known_types: vec![crate::seed::DEFAULT_TYPE.into()],
            tags: BTreeMap::new(),
            type_fields: None,
            run_authority: None,
        }
    }
}

pub struct Store {
    conn: Connection,
    pub opts: StoreOpts,
}

/// Per-transaction context: the connection inside the transaction, the
/// clock and the acting actor.
pub struct Ctx<'a> {
    pub conn: &'a Connection,
    pub now: jiff::Timestamp,
    pub actor: Option<ActorId>,
    pub opts: &'a StoreOpts,
    /// Prospective identity compiled by a managed launcher before admission.
    /// Scoped to this transaction, including nested worker reservations.
    pub launch_id: Option<uuid::Uuid>,
}

// Persisted schedules can mix whole-second and fractional RFC3339 instants.
// Text ordering places ".123Z" before "Z"; compare actual instants instead.
fn register_time_collation(conn: &Connection) -> rusqlite::Result<()> {
    conn.create_collation("trk_timestamp", |a, b| {
        match (a.parse::<jiff::Timestamp>(), b.parse::<jiff::Timestamp>()) {
            (Ok(a), Ok(b)) => a.cmp(&b),
            (Err(_), Err(_)) => a.cmp(b),
            (Err(_), Ok(_)) => std::cmp::Ordering::Less,
            (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
        }
    })
}

impl Store {
    /// Open an existing installation, never a project import source.
    ///
    /// # Errors
    /// Fails for missing, inaccessible or incompatible installations.
    pub fn open(path: &Path, opts: StoreOpts) -> Result<Store> {
        if !path.is_file() {
            return Err(Error::new(
                Code::NotInstalled,
                format!("no trk database at {}", path.display()),
            )
            .with_hint(
                "run `trk install` once in the selected user home (TRK_HOME, default ~/.trk)",
            ));
        }
        Self::connect(path, opts, false)
    }

    /// Open a current-schema database without migrations or write transactions.
    /// Long-lived observers must not upgrade the database as a side effect.
    ///
    /// # Errors
    /// Fails if the database is missing, unreadable or incompatible.
    pub fn open_read_only(path: &Path, opts: StoreOpts) -> Result<Store> {
        if !path.is_file() {
            return Err(Error::new(
                Code::NotInstalled,
                format!("no trk database at {}", path.display()),
            )
            .with_hint(
                "run `trk install` once in the selected user home (TRK_HOME, default ~/.trk)",
            ));
        }
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        register_time_collation(&conn)?;
        validate_database(&conn, path)?;
        Ok(Store { conn, opts })
    }

    /// `trk install`: create the database if it is missing, then open it.
    ///
    /// # Errors
    /// Fails if the directory, schema or database cannot be initialized or upgraded.
    pub fn install(path: &Path, opts: StoreOpts) -> Result<Store> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        Self::connect(path, opts, !path.exists())
    }

    /// Read-only admission for install/upgrade callers, before they write any
    /// configuration or resources. This neither creates nor migrates a database.
    /// `SQLite` may still touch WAL sidecars. Byte-preserving callers must use a
    /// disposable snapshot or a locked, sidecar-preserving inspection connection.
    ///
    /// # Errors
    /// Rejects inaccessible databases and unsupported schemas.
    pub fn check_upgrade(path: &Path) -> Result<()> {
        let probe = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        probe.busy_timeout(std::time::Duration::from_millis(5000))?;
        validate_database(&probe, path)
    }

    /// Validate an inspection connection without taking ownership of its I/O mode.
    /// `path` identifies the original database in diagnostics, even for a snapshot.
    ///
    /// # Errors
    /// Rejects incompatible application identities or schema versions.
    pub fn validate_upgrade(conn: &Connection, path: &Path) -> Result<()> {
        validate_database(conn, path)
    }

    fn connect(path: &Path, opts: StoreOpts, create: bool) -> Result<Store> {
        // Refuse unsupported versions and incompatible data before any writable
        // connection, journal-mode change, backup, or recovery attempt.
        if !create {
            Self::check_upgrade(path)?;
        }
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
            | if create {
                rusqlite::OpenFlags::SQLITE_OPEN_CREATE
            } else {
                rusqlite::OpenFlags::empty()
            };
        let mut conn = Connection::open_with_flags(path, flags)?;
        register_time_collation(&conn)?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.set_transaction_behavior(TransactionBehavior::Immediate);
        conn.pragma_update(None, "foreign_keys", "ON")?;
        // REPLACE must not bypass deletion guards on immutable history.
        conn.pragma_update(None, "recursive_triggers", "ON")?;
        if create {
            let tx = conn.transaction()?;
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.execute_batch(include_str!("migration_v31.sql"))?;
            tx.execute_batch(include_str!("migration_v32.sql"))?;
            tx.execute_batch(&format!(
                "CREATE VIEW ready AS SELECT i.* FROM issue i WHERE {}",
                crate::query::ready_predicate()
            ))?;
            tx.pragma_update(None, "application_id", INSTALLATION_ID)?;
            tx.pragma_update(None, "user_version", schema_version())?;
            tx.commit()?;
        } else {
            validate_database(&conn, path)?;
            if conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?
                < schema_version()
            {
                let backup = migration_backup(&conn, path)?;
                let migrated = (|| -> Result<()> {
                    let tx = conn.transaction()?;
                    validate_database(&tx, path)?;
                    let version =
                        tx.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))?;
                    if version < 31 {
                        tx.execute_batch(include_str!("migration_v31.sql"))?;
                    }
                    if version < 32 {
                        tx.execute_batch(include_str!("migration_v32.sql"))?;
                        tx.pragma_update(None, "user_version", schema_version())?;
                    }
                    tx.commit()?;
                    Ok(())
                })();
                finish_migration_backup(path, &backup, migrated.is_ok())?;
                migrated?;
            }
        }
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Ok(Store { conn, opts })
    }

    pub fn now(&self) -> jiff::Timestamp {
        self.opts.now.unwrap_or_else(jiff::Timestamp::now)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Run `f` in a deferred (read) transaction.
    ///
    /// # Errors
    /// Propagates invalid actors, transaction errors and errors returned by `f`.
    pub fn read<T>(&self, actor: Option<&str>, f: impl FnOnce(&Ctx) -> Result<T>) -> Result<T> {
        let tx = Transaction::new_unchecked(&self.conn, TransactionBehavior::Deferred)?;
        let actor = actor.map(ActorId::parse).transpose()?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor,
            opts: &self.opts,
            launch_id: None,
        };
        let out = f(&ctx)?;
        drop(ctx);
        tx.commit()?;
        Ok(out)
    }

    /// Run `f` in one `BEGIN IMMEDIATE` transaction. With `dry_run` every
    /// check runs and the transaction is rolled back.
    ///
    /// # Errors
    /// Propagates actor, lease, transaction and callback errors without committing partial writes.
    pub fn write<T>(
        &mut self,
        actor: &str,
        dry_run: bool,
        f: impl FnOnce(&mut Ctx) -> Result<T>,
    ) -> Result<T> {
        let actor_id = ActorId::parse(actor)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Lock acquisition can wait past a lease deadline.
        let now = self.opts.now.unwrap_or_else(jiff::Timestamp::now);
        let mut ctx = Ctx {
            conn: &tx,
            now,
            actor: Some(actor_id),
            opts: &self.opts,
            launch_id: None,
        };
        ctx.ensure_actor(actor, None)?;
        ctx.sweep_leases()?;
        let out = f(&mut ctx)?;
        drop(ctx);
        if dry_run {
            tx.rollback()?;
        } else {
            tx.commit()?;
        }
        Ok(out)
    }

    /// Forget only a disabled, unconfigured worker's persisted setting.
    ///
    /// The caller must hold lifecycle control through this call. The validator
    /// must reload configuration and reject a still-configured worker; it runs
    /// after acquiring the write transaction. Unlike ordinary writes, cleanup
    /// never sweeps leases or changes any session's ownership.
    ///
    /// # Errors
    /// Rejects failed configuration validation and propagates storage errors.
    pub fn forget_worker(
        &mut self,
        actor: &str,
        name: &str,
        validate_configuration: impl FnOnce() -> Result<()>,
    ) -> Result<bool> {
        let actor_id = ActorId::parse(actor)?;
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let ctx = Ctx {
            conn: &tx,
            now: self.opts.now.unwrap_or_else(jiff::Timestamp::now),
            actor: Some(actor_id),
            opts: &self.opts,
            launch_id: None,
        };
        ctx.ensure_actor(actor, None)?;
        validate_configuration()?;
        let deleted = ctx.forget_worker(name)?;
        drop(ctx);
        tx.commit()?;
        Ok(deleted)
    }

    /// `trk backup`: a consistent copy via `VACUUM INTO`.
    ///
    /// # Errors
    /// Rejects an existing destination or a failed database copy.
    pub fn backup(&self, path: &Path) -> Result<()> {
        if path.exists() {
            return Err(bad_args(format!("{} already exists", path.display())));
        }
        self.conn
            .execute("VACUUM INTO ?1", params![path.to_string_lossy()])?;
        Ok(())
    }
}

/// `SQLite` application ID "TRKU". No project version is an earlier release
/// of the installation database, even if its `user_version` was restamped.
const INSTALLATION_ID: i64 = 0x5452_4b55;
pub const MIN_SCHEMA_VERSION: u32 = 30;

fn version_error(path: &Path, version: i64) -> Error {
    Error::new(
        if version > i64::from(schema_version()) { Code::NewerDatabase } else { Code::UnsupportedDatabase },
        format!("{} has SQLite storage version {version}; supported versions are {MIN_SCHEMA_VERSION}..={}", path.display(), schema_version()),
    )
    .with_detail("database", path.to_string_lossy().as_ref())
    .with_detail("database_version", version)
    .with_detail("minimum_supported_version", MIN_SCHEMA_VERSION)
    .with_detail("supported_version", schema_version())
    .with_hint("preserve the original database and use a compatible trk binary; project databases require explicit offline import, not an in-place upgrade, downgrade or reset; observers never migrate")
}

fn validate_database(conn: &Connection, path: &Path) -> Result<()> {
    let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if !(i64::from(MIN_SCHEMA_VERSION)..=i64::from(schema_version())).contains(&version) {
        return Err(version_error(path, version));
    }
    let app: i64 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    if app != INSTALLATION_ID
        || conn
            .prepare(
                "SELECT i.repository_id, r.primary_root, r.git_common_dir, r.git_identity,
                e.previous_repository_id, e.repository_id, x.repository_id, x.git_identity,
                m.old_key, m.destination_key, s.fingerprint
         FROM issue i, repository r, event e, run x, import_mapping m, import_source s LIMIT 0",
            )
            .is_err()
    {
        return Err(Error::new(Code::UnsupportedDatabase,
            format!("{} is not a compatible trk installation database", path.display()))
            .with_detail("database", path.to_string_lossy().as_ref())
            .with_detail("database_version", version)
            .with_hint("preserve the database; use a compatible binary or an explicit offline import for project storage"));
    }
    Ok(())
}

/// Latest `SQLite` migration version supported by this binary; opens no database.
#[must_use]
pub fn schema_version() -> u32 {
    32
}

// ----------------------------------------------------------------------
// Helpers on the transaction context
// ----------------------------------------------------------------------

impl Ctx<'_> {
    #[must_use]
    pub fn ts(&self) -> String {
        fmt_ts(self.now)
    }

    /// # Errors
    /// Anonymous read transactions have no authority to act.
    pub fn actor(&self) -> Result<&ActorId> {
        self.actor
            .as_ref()
            .ok_or_else(|| Error::new(Code::NotPermitted, "operation requires an actor"))
    }

    /// # Errors
    /// Returns an error if the transaction has no actor.
    pub fn actor_str(&self) -> Result<String> {
        Ok(self.actor()?.to_string())
    }

    #[allow(
        clippy::needless_pass_by_value,
        reason = "consume event payloads built inline; callers need not retain a JSON tree"
    )]
    ///
    /// # Errors
    /// Requires an actor and a payload accepted by the event log.
    pub fn event(&self, issue: Option<&str>, op: &str, payload: Value) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO event (issue_id, actor, at, op, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![issue, self.actor_str()?, self.ts(), op, payload.to_string()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Insert the actor row if missing.
    ///
    /// # Errors
    /// Rejects invalid actor identifiers and incompatible attribution.
    pub fn ensure_actor(&self, id: &str, on_behalf_of: Option<&str>) -> Result<()> {
        let parsed = ActorId::parse(id)?;
        let exists: bool = self
            .conn
            .query_row("SELECT 1 FROM actor WHERE id = ?1", [id], |_| Ok(true))
            .optional()?
            .unwrap_or(false);
        if let Some(obo) = on_behalf_of {
            self.ensure_actor(obo, None)?;
        }
        if exists {
            if let Some(obo) = on_behalf_of {
                self.conn.execute(
                    "UPDATE actor SET on_behalf_of = ?2 WHERE id = ?1 AND on_behalf_of IS NULL",
                    params![id, obo],
                )?;
            }
            return Ok(());
        }
        let (kind, harness) = match &parsed {
            ActorId::Human { .. } => ("human", None),
            ActorId::Agent { harness, .. } => {
                // Harnesses are registered the first time one acts.
                self.conn.execute(
                    "INSERT OR IGNORE INTO harness (name) VALUES (?1)",
                    [harness],
                )?;
                ("agent", Some(harness.clone()))
            }
        };
        self.conn.execute(
            "INSERT INTO actor (id, kind, harness, on_behalf_of, first_seen) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![id, kind, harness, on_behalf_of, self.ts()],
        )?;
        Ok(())
    }

    /// End claims whose lease has expired, returning their issues to open.
    /// Pending launches cannot be retried safely on lease expiry; confirmed
    /// sessions retain ordinary lease semantics, including expiry after a wake.
    ///
    /// # Errors
    /// Fails if expiring a claim or recording the resulting transitions fails.
    pub fn sweep_leases(&self) -> Result<usize> {
        let mut st = self.conn.prepare(
            "UPDATE claim SET released_at = ?1, release_reason = 'expired'
             WHERE released_at IS NULL AND lease_until < ?1
               AND NOT EXISTS (
                   SELECT 1 FROM worker_attempt w WHERE w.claim = claim.id
                     AND w.phase IN ('reserved', 'launching')
               )
               AND NOT EXISTS (
                   SELECT 1 FROM run r WHERE r.id = claim.run_id
                     AND r.current_claim = claim.id AND r.phase = 'launching'
                     AND r.ended_at IS NULL
               )
             RETURNING id, issue_id, actor, lease_until",
        )?;
        let rows: Vec<(i64, String, String, String)> = st
            .query_map([self.ts()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?
            .collect::<std::result::Result<_, _>>()?;
        drop(st);
        for (claim_id, issue_id, claimant, lease_until) in &rows {
            self.conn.execute(
                "UPDATE issue SET state = 'open', updated_at = ?2 WHERE id = ?1",
                params![issue_id, self.ts()],
            )?;
            let cause = self.restoration_cause(issue_id, *claim_id)?;
            if let Some(cause) = &cause {
                self.event(
                    Some(issue_id),
                    "note",
                    json!({"body": Self::restoration_note(issue_id, cause, "the restored claim's lease expired")}),
                )?;
            }
            self.event(
                Some(issue_id),
                "release",
                json!({"claim": claim_id, "claimant": claimant, "reason": "expired",
                       "lease_until": lease_until, "from": "claimed", "to": "open",
                       "restoration_cause": cause}),
            )?;
        }
        Ok(rows.len())
    }

    // ------------------------------------------------------------------
    // Lookups
    // ------------------------------------------------------------------

    /// Check for an exact stored ID, including historical keys.
    ///
    /// # Errors
    /// Rejects empty keys and keys with no exact match.
    pub fn resolve_id(&self, id: &str) -> Result<String> {
        if id.is_empty() {
            return Err(bad_args("empty issue id"));
        }
        if !self.issue_exists(id)? {
            return Err(not_found("issue", id));
        }
        Ok(id.to_owned())
    }

    pub(crate) fn issue_exists(&self, id: &str) -> Result<bool> {
        Ok(self
            .conn
            .query_row("SELECT 1 FROM issue WHERE id = ?1", [id], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// Shell completion only. Prefix matching here never changes ID resolution.
    ///
    /// # Errors
    /// Fails if the issue index cannot be read as text.
    pub fn complete_issue_ids(&self, prefix: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM issue WHERE id >= ?1 ORDER BY id")?;
        let mut rows = stmt.query([prefix])?;
        let mut matches = Vec::new();
        while let Some(row) = rows.next()? {
            let id = row.get_ref(0)?.as_str().map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?;
            if !id.starts_with(prefix) {
                break;
            }
            matches.push(id.to_owned());
        }
        Ok(matches)
    }

    ///
    /// # Errors
    /// Fails if the exact issue is missing or its row is malformed.
    pub fn issue(&self, id: &str) -> Result<Issue> {
        self.conn
            .query_row(
                &format!("SELECT {ISSUE_COLS} FROM issue i WHERE i.id = ?1"),
                [id],
                row_to_issue,
            )
            .optional()?
            .ok_or_else(|| not_found("issue", id))
    }

    ///
    /// # Errors
    /// Fails if the active claim cannot be queried or decoded.
    pub fn active_claim(&self, issue_id: &str) -> Result<Option<Claim>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {CLAIM_COLS} FROM claim c LEFT JOIN actor a ON a.id = c.actor WHERE c.issue_id = ?1 AND c.released_at IS NULL"),
                [issue_id],
                row_to_claim,
            )
            .optional()?)
    }

    /// The active claim, or the latest claim ended by the current wait.
    /// A waiting session must restore its claim before lifecycle changes.
    ///
    /// # Errors
    /// Fails if current or waiting session ownership cannot be read.
    pub fn session_claim(&self, issue_id: &str) -> Result<Option<Claim>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {CLAIM_COLS} FROM claim c
                     LEFT JOIN actor a ON a.id = c.actor JOIN issue i ON i.id = c.issue_id
                     WHERE c.issue_id = ?1 AND {SESSION_CLAIM_FILTER}
                     ORDER BY c.released_at IS NOT NULL LIMIT 1"
                ),
                [issue_id],
                row_to_claim,
            )
            .optional()?)
    }

    ///
    /// # Errors
    /// Fails if the latest claim cannot be queried or decoded.
    pub fn latest_claim(&self, issue_id: &str) -> Result<Option<Claim>> {
        Ok(self
            .conn
            .query_row(
                &format!(
                    "SELECT {CLAIM_COLS} FROM claim c LEFT JOIN actor a ON a.id = c.actor
                      WHERE c.issue_id = ?1 ORDER BY c.id DESC LIMIT 1"
                ),
                [issue_id],
                row_to_claim,
            )
            .optional()?)
    }

    ///
    /// # Errors
    /// Fails if claim history cannot be queried or decoded.
    pub fn claims(&self, issue_id: &str) -> Result<Vec<Claim>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {CLAIM_COLS} FROM claim c LEFT JOIN actor a ON a.id = c.actor WHERE c.issue_id = ?1 ORDER BY c.id"
        ))?;
        let v = st
            .query_map([issue_id], row_to_claim)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// The issues this one blocks (`outgoing`) or is blocked by.
    ///
    /// # Errors
    /// Fails if dependency endpoints cannot be queried or decoded.
    pub fn edges(&self, issue_id: &str, outgoing: bool) -> Result<Vec<Edge>> {
        let (from, to) = if outgoing {
            ("src", "dst")
        } else {
            ("dst", "src")
        };
        let mut st = self.conn.prepare_cached(&format!(
            "SELECT d.{to}, o.title, o.state, o.priority, o.epic, o.close_reason,
                    r.primary_root, r.git_common_dir, r.git_identity, r.id, r.label, r.unavailable_since
             FROM dep d LEFT JOIN issue o ON o.id = d.{to}
             LEFT JOIN repository r ON r.id = o.repository_id
             WHERE d.{from} = ?1 ORDER BY d.{to}"
        ))?;
        let mut rows = st.query([issue_id])?;
        let mut edges = Vec::new();
        while let Some(row) = rows.next()? {
            let id: String = row.get(0)?;
            let Some(title) = row.get(1)? else {
                return Err(Error::new(
                    Code::DbCorrupt,
                    format!("unresolved dependency endpoint {id} for {issue_id}"),
                )
                .with_issue(issue_id));
            };
            edges.push(Edge {
                id,
                repository: match crate::repository::Checkout::from_row(row, 6)? {
                    Some(checkout) => Some(crate::repository::Repository {
                        checkout,
                        id: row.get(9)?,
                        label: row.get(10)?,
                        unavailable_since: row.get(11)?,
                    }),
                    None => None,
                },
                title,
                state: state_col(row, 2)?,
                priority: row.get(3)?,
                epic: row.get(4)?,
                close_reason: row.get(5)?,
            });
        }
        Ok(edges)
    }

    /// The issue's links, oldest first.
    ///
    /// # Errors
    /// Fails if the stored link rows cannot be queried or decoded.
    pub fn links(&self, issue_id: &str) -> Result<Vec<Link>> {
        let mut st = self
            .conn
            .prepare("SELECT url, label FROM link WHERE issue_id = ?1 ORDER BY rowid")?;
        let v = st
            .query_map([issue_id], |r| {
                Ok(Link {
                    url: r.get(0)?,
                    label: r.get(1)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    ///
    /// # Errors
    /// Fails if the issue history cannot be read or a payload is malformed.
    pub fn events(&self, issue_id: &str) -> Result<Vec<Event>> {
        let mut st = self.conn.prepare(
            "SELECT seq, issue_id, actor, at, op, payload FROM event WHERE issue_id = ?1 ORDER BY seq",
        )?;
        let v = st
            .query_map([issue_id], row_to_event)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// All project history, including events that do not belong to an issue.
    ///
    /// # Errors
    /// Fails if the event log cannot be read or a payload is malformed.
    pub fn all_events(&self) -> Result<Vec<Event>> {
        let mut st = self
            .conn
            .prepare("SELECT seq, issue_id, actor, at, op, payload FROM event ORDER BY seq")?;
        let events = st
            .query_map([], row_to_event)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(events)
    }
}

pub(crate) const SESSION_CLAIM_FILTER: &str = "(c.released_at IS NULL OR (
        i.state = 'waiting' AND c.release_reason = 'waiting'
        AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.claim_id = c.id)
        AND c.id = (SELECT max(latest.id) FROM claim latest WHERE latest.issue_id = c.issue_id)
    ))";

pub const CLAIM_COLS: &str = "c.id, c.issue_id, c.actor, a.on_behalf_of, c.claimed_at, c.lease_until, c.worktree, \
     c.host, c.agent, c.terminal, c.released_at, c.release_reason, c.launcher, c.run_id, c.authority_generation";

///
/// # Errors
/// Rejects missing or invalid claim columns, including invalid managed identities.
pub fn row_to_claim(r: &rusqlite::Row) -> rusqlite::Result<Claim> {
    Ok(Claim {
        id: r.get(0)?,
        issue_id: r.get(1)?,
        actor: r.get(2)?,
        on_behalf_of: r.get(3)?,
        claimed_at: r.get(4)?,
        lease_until: r.get(5)?,
        worktree: r.get(6)?,
        host: r.get(7)?,
        agent: r.get(8)?,
        terminal: r.get(9)?,
        released_at: r.get(10)?,
        release_reason: r.get(11)?,
        launcher: r.get(12)?,
        run_id: r.get(13)?,
        authority_generation: r.get(14)?,
    })
}

fn row_to_event(r: &rusqlite::Row) -> rusqlite::Result<Event> {
    let payload: String = r.get(5)?;
    Ok(Event {
        seq: r.get(0)?,
        issue_id: r.get(1)?,
        actor: r.get(2)?,
        at: r.get(3)?,
        op: r.get(4)?,
        payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
    })
}

fn state_col(r: &rusqlite::Row, idx: usize) -> rusqlite::Result<State> {
    let s: String = r.get(idx)?;
    State::parse(&s).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            idx,
            rusqlite::types::Type::Text,
            format!("unknown state '{s}'").into(),
        )
    })
}

///
/// # Errors
/// Rejects missing columns, invalid issue states and malformed stored content.
pub fn row_to_issue(r: &rusqlite::Row) -> rusqlite::Result<Issue> {
    Ok(Issue {
        id: r.get(0)?,
        repository_id: r.get(23)?,
        state: state_col(r, 1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        content: match r.get::<_, Option<String>>(21)? {
            Some(content) => serde_json::from_str(&content).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    21,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
            None => crate::content::IssueContent::LegacyDescription { text: r.get(3)? },
        },
        priority: r.get(4)?,
        difficulty: r.get(20)?,
        issue_type: r.get(5)?,
        tags: serde_json::from_str(&r.get::<_, String>(22)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                22,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        close_reason: r.get(6)?,
        waiting_reason: r.get(7)?,
        check_interval: r.get(8)?,
        next_check_at: r.get(9)?,
        last_check_at: r.get(10)?,
        wait_cwd: r.get(11)?,
        created_by: r.get(12)?,
        created_at: r.get(13)?,
        updated_at: r.get(14)?,
        closed_at: r.get(15)?,
        wake_count: r.get(16)?,
        epic: r.get(17)?,
        waiting_on_pass: {
            let action: String = r.get(18)?;
            match action.as_str() {
                "close" => OnPass::Close,
                "wake" => OnPass::Wake,
                _ => {
                    return Err(rusqlite::Error::FromSqlConversionFailure(
                        18,
                        rusqlite::types::Type::Text,
                        format!("unknown on_pass action '{action}'").into(),
                    ));
                }
            }
        },
        blocker_mode: {
            let mode: String = r.get(19)?;
            BlockerMode::parse(&mode).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    19,
                    rusqlite::types::Type::Text,
                    format!("unknown blocker mode '{mode}'").into(),
                )
            })?
        },
    })
}

impl crate::query::QueryCtx for Ctx<'_> {
    fn me(&self) -> Option<String> {
        self.actor.as_ref().map(std::string::ToString::to_string)
    }
    fn now(&self) -> jiff::Timestamp {
        self.now
    }
    fn resolve_id(&self, s: &str) -> Result<String> {
        Ctx::resolve_id(self, s)
    }
}

const AUTOMATIC_BACKUP_LIMIT: usize = 5;

fn migration_backup(conn: &Connection, path: &Path) -> Result<PathBuf> {
    let directory = path.with_file_name("backups");
    std::fs::create_dir_all(&directory)?;
    let prefix = format!(
        "{}.migration-",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let backup = directory.join(format!(
        "{prefix}{:020}-{:016x}.db.attempt",
        jiff::Timestamp::now().as_nanosecond(),
        rand::random::<u64>()
    ));
    conn.execute("VACUUM INTO ?1", params![backup.to_string_lossy()])?;
    Ok(backup)
}

fn finish_migration_backup(path: &Path, attempt: &Path, succeeded: bool) -> Result<PathBuf> {
    let directory = path.with_file_name("backups");
    let prefix = format!(
        "{}.migration-",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let pending = directory.join(format!("{prefix}pending.db"));
    // Failed retries replace one recovery point without consuming history slots.
    // Rename only after VACUUM completes, so a failed snapshot cannot replace it.
    if !succeeded {
        std::fs::rename(attempt, &pending)?;
        return Ok(pending);
    }
    let backup = attempt.with_extension("");
    std::fs::rename(attempt, &backup)?;
    match std::fs::remove_file(&pending) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    // Only our timestamp/random names are eligible; manual backups stay intact.
    let mut automatic = Vec::new();
    for entry in std::fs::read_dir(&directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Some((timestamp, random)) = name
            .strip_prefix(&prefix)
            .and_then(|name| name.strip_suffix(".db"))
            .and_then(|name| name.split_once('-'))
        else {
            continue;
        };
        if timestamp.len() == 20
            && timestamp.bytes().all(|b| b.is_ascii_digit())
            && random.len() == 16
            && random.bytes().all(|b| b.is_ascii_hexdigit())
            && entry.file_type()?.is_file()
        {
            automatic.push(entry.path());
        }
    }
    automatic.sort_unstable();
    let mut remaining = automatic.len();
    for old in &automatic {
        if remaining <= AUTOMATIC_BACKUP_LIMIT {
            break;
        }
        // Even if the clock moved backwards, keep the snapshot for this attempt.
        if old != &backup {
            std::fs::remove_file(old)?;
            remaining -= 1;
        }
    }
    Ok(backup)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ClaimOpts, NewIssue, WaitOpts};
    use crate::view::With;
    use rusqlite_migration::{M, MigrationDefinitionError, Migrations};

    #[test]
    fn adoption_upgrade_preserves_both_installation_baselines_and_recovery_copies() -> Result<()> {
        let fresh = tempfile::tempdir()?;
        let current = Store::install(&fresh.path().join("trk.db"), StoreOpts::default())?;
        let schema = |db: &Connection| -> rusqlite::Result<Vec<String>> {
            db.prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")?
                .query_map([], |row| row.get(0))?
                .collect()
        };
        let expected = schema(current.conn())?;
        for version in [30, 31] {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("trk.db");
            let mut store = Store::install(&path, StoreOpts::default())?;
            let id = store.write("human:fixture@example.invalid", false, |c| {
                c.create(NewIssue {
                    title: "Retain the original issue".into(),
                    ..NewIssue::default()
                })
            })?;
            store
                .conn()
                .execute_batch("DROP TABLE work_binding; DROP TABLE adoption_intent;")?;
            if version == 30 {
                store.conn().execute_batch("DROP TABLE queue_execution;")?;
            }
            store.conn().pragma_update(None, "user_version", version)?;
            drop(store);
            let backups = dir.path().join("backups");
            std::fs::write(&backups, b"occupied")?;
            assert!(Store::open(&path, StoreOpts::default()).is_err());
            let before = Store::open_read_only(&path, StoreOpts::default())?;
            assert_eq!(
                before
                    .conn()
                    .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
                version
            );
            let issue = before.read(None, |c| c.show(&id, With::default()))?;
            drop(before);
            std::fs::remove_file(&backups)?;
            let upgraded = Store::open(&path, StoreOpts::default())?;
            assert_eq!(schema(upgraded.conn())?, expected);
            assert_eq!(
                upgraded.read(None, |c| c.show(&id, With::default()))?,
                issue
            );
            drop(upgraded);
            let reopened = Store::open(&path, StoreOpts::default())?;
            assert_eq!(
                reopened.read(None, |c| c.show(&id, With::default()))?,
                issue
            );
            let copies = std::fs::read_dir(&backups)?.collect::<std::io::Result<Vec<_>>>()?;
            assert_eq!(copies.len(), 1);
            let restored = dir.path().join("restore.db");
            std::fs::copy(copies[0].path(), &restored)?;
            let recovered = Store::open_read_only(&restored, StoreOpts::default())?;
            assert_eq!(
                recovered
                    .conn()
                    .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
                version
            );
            assert_eq!(
                recovered.read(None, |c| c.show(&id, With::default()))?,
                issue
            );
        }
        Ok(())
    }

    #[test]
    fn adoption_migration_rolls_back_earlier_steps_on_failure() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("trk.db");
        let store = Store::install(&path, StoreOpts::default())?;
        store.conn().execute_batch("DROP TABLE work_binding; DROP TABLE adoption_intent;
            DROP TABLE queue_execution; CREATE TABLE work_binding(conflict); PRAGMA user_version=30;")?;
        drop(store);
        assert!(Store::open(&path, StoreOpts::default()).is_err());
        for original in [path, dir.path().join("backups/trk.db.migration-pending.db")] {
            let db = Connection::open(original)?;
            assert_eq!(
                db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?,
                30
            );
            assert!(!db.prepare("SELECT 1 FROM sqlite_schema WHERE name IN ('queue_execution','adoption_intent')")?.exists([])?);
        }
        Ok(())
    }

    // Frozen project migrations exercise disposable source fixtures only.
    // No runtime Store admission path may replay them into an installation.
    const PROJECT_BASELINE: u32 = 26;

    fn project_preflight(conn: &Connection) -> Result<()> {
        let version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 27 {
            let (unsupported, live): (bool, bool) =
                conn.query_row(include_str!("migration_v27_preflight.sql"), [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
            if unsupported {
                return Err(Error::new(Code::UnsupportedDatabase,
                "SQLite storage contains unsupported wait state or historical shell-wait evidence")
                .with_hint("preserve this tracker; finish pending named gates with the original binary before upgrading. No wait importer or automatic deletion is provided"));
            }
            if live {
                return Err(Error::new(Code::Busy,
                "SQLite storage upgrade refused while session or queue ownership remains")
                .with_hint("finish sessions and stop queue/worker supervisors and observers with the original binary, then back up the tracker before upgrading; never clear ownership to bypass this check"));
            }
        }
        Ok(())
    }

    fn migrate(conn: &mut Connection, path: &Path, migrations: &[M<'_>]) -> Result<()> {
        let database_version: u32 =
            conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        let needs_backup = (database_version as usize) < migrations.len()
            && (database_version != 0
                || conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
                    [],
                    |row| row.get::<_, bool>(0),
                )?);
        let backup = if needs_backup {
            Some(migration_backup(conn, path)?)
        } else {
            None
        };
        let result = Migrations::from_slice(migrations).to_latest(conn);
        let backup = backup
            .map(|backup| finish_migration_backup(path, &backup, result.is_ok()))
            .transpose()?;
        match result {
            Err(rusqlite_migration::Error::MigrationDefinition(
                MigrationDefinitionError::DatabaseTooFarAhead,
            )) => {
                let database_version: u32 =
                    conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
                Err(Error::new(
                    Code::NewerDatabase,
                    format!(
                        "{} has SQLite migration version {database_version}, but this trk supports \
                     only up to {}; the database was opened by a newer trk",
                        path.display(),
                        migrations.len(),
                    ),
                )
                .with_detail("database", path.to_string_lossy().as_ref())
                .with_detail("database_version", database_version)
                .with_detail("supported_version", migrations.len())
                .with_hint(
                    "upgrade trk, then run `trk show` with the same project directory, issue and \
                 actor before resuming. If the claim is gone or the issue is blocked, preserve \
                 the handoff for the human; do not bypass claim or blocker rules. Do not \
                 downgrade or reset the database.",
                ))
            }
            Err(error) => {
                let mut error = Error::new(Code::Internal, format!("SQLite migration failed: {error}"))
                .with_detail("database", path.to_string_lossy().as_ref())
                .with_detail("database_version", database_version)
                .with_hint("the migration transaction was rolled back; preserve the original database and recovery backup, fix the reported cause with a compatible binary, and retry; never reset or automatically restore over live data");
                if let Some(backup) = backup {
                    error = error.with_detail("backup", backup.to_string_lossy().as_ref());
                }
                Err(error)
            }
            Ok(()) => {
                if let Some(backup) = backup {
                    eprintln!(
                        "trk: migrated database from version {database_version} to {}; backup: {:?}",
                        migrations.len(),
                        backup
                    );
                }
                Ok(())
            }
        }
    }

    fn migrations() -> [M<'static>; 29] {
        // Reserved version slots preserve rusqlite_migration's absolute numbering.
        // Admission rejects every pre-floor database; fresh installs use schema.sql.
        // These slots are not an alternate initializer or historical importer.
        std::array::from_fn(|index| {
            if index < PROJECT_BASELINE as usize {
                M::up("")
            } else if index == 26 {
                M::up_with_hook("", |tx: &rusqlite::Transaction<'_>| {
                    // Recheck under the write lock: preflight and backup must not
                    // grant permission to discard a concurrent old process's work.
                    let (unsupported, live): (bool, bool) =
                        tx.query_row(include_str!("migration_v27_preflight.sql"), [], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })?;
                    if unsupported || live {
                        return Err(rusqlite_migration::HookError::Hook(
                        "SQLite migration admission changed; preserve the tracker and stop old processes before retrying".into(),
                    ));
                    }
                    tx.execute_batch(include_str!("migration_v27.sql"))?;
                    if tx
                        .prepare("PRAGMA foreign_key_check")?
                        .query([])?
                        .next()?
                        .is_some()
                    {
                        return Err(rusqlite_migration::HookError::Hook(
                            "SQLite migration failed foreign-key validation".into(),
                        ));
                    }
                    Ok(())
                })
            } else if index == 27 {
                M::up(include_str!("migration_v28.sql"))
            } else {
                M::up(include_str!("migration_v29.sql"))
            }
        })
    }

    fn baseline_connection(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(include_str!("../tests/fixtures/schema_v26.sql"))
            .unwrap();
        conn.pragma_update(None, "user_version", PROJECT_BASELINE)
            .unwrap();
        conn
    }

    fn directory_snapshot(directory: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        fn visit(root: &Path, directory: &Path, entries: &mut BTreeMap<PathBuf, Option<Vec<u8>>>) {
            for entry in std::fs::read_dir(directory).unwrap() {
                let path = entry.unwrap().path();
                let relative = path.strip_prefix(root).unwrap().to_owned();
                if path.is_dir() {
                    entries.insert(relative, None);
                    visit(root, &path, entries);
                } else {
                    entries.insert(relative, Some(std::fs::read(&path).unwrap()));
                }
            }
        }
        let mut entries = BTreeMap::new();
        visit(directory, directory, &mut entries);
        entries
    }

    fn assert_refused_without_changes(path: &Path, expected: Code) {
        let before = directory_snapshot(path.parent().unwrap());
        let error = Store::check_upgrade(path).unwrap_err();
        assert_eq!(error.code(), expected);
        assert_eq!(directory_snapshot(path.parent().unwrap()), before);
        for open in [Store::open, Store::install] {
            let error = open(path, StoreOpts::default()).err().unwrap();
            assert_eq!(error.code(), expected);
            assert_eq!(directory_snapshot(path.parent().unwrap()), before);
        }
        let error = Store::open_read_only(path, StoreOpts::default())
            .err()
            .unwrap();
        assert_eq!(
            error.code(),
            if expected == Code::NewerDatabase {
                Code::NewerDatabase
            } else {
                Code::UnsupportedDatabase
            }
        );
        assert_eq!(directory_snapshot(path.parent().unwrap()), before);
    }

    fn sql_rows(conn: &Connection, sql: &str) -> Vec<Vec<rusqlite::types::Value>> {
        let mut statement = conn.prepare(sql).unwrap();
        let columns = statement.column_count();
        statement
            .query_map([], |row| {
                (0..columns).map(|column| row.get(column)).collect()
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    }

    fn structural_schema(conn: &Connection) -> BTreeMap<String, Vec<Vec<rusqlite::types::Value>>> {
        let mut schema = BTreeMap::new();
        let mut statement = conn
            .prepare("SELECT type, name, sql FROM sqlite_schema ORDER BY type, name")
            .unwrap();
        let objects = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                ))
            })
            .unwrap();
        for object in objects {
            let (kind, name, sql) = object.unwrap();
            // Table definitions may differ in formatting after a rebuild. Compare
            // their columns, defaults, keys and indexes rather than source text.
            let definition = match kind.as_str() {
                "table" => {
                    schema.insert(
                        format!("foreign_keys:{name}"),
                        sql_rows(conn, &format!("PRAGMA foreign_key_list('{name}')")),
                    );
                    schema.insert(
                        format!("indexes:{name}"),
                        sql_rows(
                            conn,
                            &format!(
                                "SELECT name, \"unique\", origin, partial
                                 FROM pragma_index_list('{name}') ORDER BY name"
                            ),
                        ),
                    );
                    sql_rows(conn, &format!("PRAGMA table_xinfo('{name}')"))
                }
                "index" => {
                    schema.insert(
                        format!("index_columns:{name}"),
                        sql_rows(conn, &format!("PRAGMA index_xinfo('{name}')")),
                    );
                    vec![vec![rusqlite::types::Value::Text(
                        sql.unwrap_or_default()
                            .chars()
                            .filter(|c| !c.is_whitespace() && *c != '"')
                            .collect(),
                    )]]
                }
                _ => vec![vec![rusqlite::types::Value::Text(
                    sql.unwrap_or_default()
                        .chars()
                        .filter(|c| !c.is_whitespace() && *c != '"')
                        .collect(),
                )]],
            };
            schema.insert(format!("{kind}:{name}"), definition);
        }
        schema
    }

    fn seed_supported_records(conn: &Connection) {
        seed_legacy_database(conn);
        conn.execute_batch(
            "UPDATE actor SET meta = '{\"historical\":{\"session\":\"retained\"}}'
             WHERE id = 'human:alice@example.com';",
        )
        .unwrap();
        conn.execute_batch(
            "INSERT INTO epic(name, created_by, created_at)
             VALUES ('baseline', 'human:alice@example.com', '2026-11-20T10:00:00Z');
             UPDATE issue SET epic = 'baseline', difficulty = 'hard',
               tags = '[\"preserved\"]' WHERE id = 'trk-old';
             INSERT INTO issue(id, title, state, waiting_reason, created_by, created_at, updated_at)
             VALUES ('trk-wait', 'Manual decision', 'waiting', 'Discuss legacy_shell wording',
               'human:alice@example.com', '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');
             INSERT INTO issue(id, title, state, close_reason, closed_at, created_by, created_at, updated_at)
             VALUES ('trk-done', 'Completed blocker', 'closed', 'done', '2026-11-20T10:00:00Z',
               'human:alice@example.com', '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');
             INSERT INTO dep(src, dst, created_by, created_at)
             VALUES ('trk-done', 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z');
             INSERT INTO link(issue_id, url, label, created_by, created_at)
             VALUES ('trk-old', 'https://example.com/preserved', 'Evidence',
               'human:alice@example.com', '2026-11-20T10:00:00Z');
             INSERT INTO claim(id, issue_id, actor, claimed_at, released_at, release_reason)
             VALUES (9, 'trk-old', 'human:alice@example.com', '2026-11-20T09:00:00Z',
               '2026-11-20T10:00:00Z', 'unclaimed');
             INSERT INTO run(id, issue_id, actor, authority_generation, current_claim, phase,
               created_at, ended_at, outcome, host, launcher, terminal)
             VALUES ('historical-run', 'trk-old', 'human:alice@example.com', 1, 9, 'ended',
               '2026-11-20T09:00:00Z', '2026-11-20T10:00:00Z', 'released',
               'historical-host', 'tmux', 'preserved-terminal');
             UPDATE claim SET run_id = 'historical-run', authority_generation = 1 WHERE id = 9;
             INSERT INTO run_session(run_id, revoked) VALUES ('historical-run', 1);
             INSERT INTO worker_attempt(id, worker, issue, actor, claim, phase, pid, created_at, run_id)
             VALUES ('historical-attempt', 'bugs', 'trk-old', 'human:alice@example.com', 9,
               'ended', 1, '2026-11-20T09:00:00Z', 'historical-run');
             INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot)
             VALUES ('manual-wait', 'trk-wait', 2,
               '{\"wait_id\":\"manual-wait\",\"revision\":2,\"accepted_at\":\"2026-11-20T10:00:00Z\",
                 \"pending_work\":\"Discuss legacy_shell wording\",\"obligations\":{},\"kind\":\"manual\"}');
             UPDATE queue_setting SET enabled = 0, set_by = 'human:alice@example.com',
               set_at = '2026-11-20T10:00:00Z';
             INSERT INTO worker_setting(name, enabled, set_by, set_at, last_failure, last_dispatch)
             VALUES ('bugs', 0, 'human:alice@example.com', '2026-11-20T10:00:00Z', NULL, NULL);",
        )
        .unwrap();
        for (issue, wait_id) in [
            ("trk-done", "completed-gate"),
            ("trk-wait", "superseded-gate"),
        ] {
            let snapshot = json!({
                "wait_id": wait_id,
                "revision": 1,
                "accepted_at": "2026-11-20T09:00:00Z",
                "pending_work": "Retained named wait",
                "obligations": {},
                "kind": "gated",
                "gate": "std.gates.local-merged",
                "definition_fingerprint": "retired-policy-v26",
                "inputs": {"issue": issue},
                "context": {"issue": issue},
                "handler": {"program": "historical-gate"},
                "display": crate::gate::DisplaySchema::default(),
                "schedule": {
                    "interval_seconds": 60,
                    "timeout_ms": 1000,
                    "next_check_at": "2026-11-20T10:01:00Z"
                },
                "on_pass": "close",
                "purpose": "completion"
            });
            conn.execute(
                "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES (?1, ?2, 1, ?3)",
                params![wait_id, issue, snapshot.to_string()],
            )
            .unwrap();
        }
    }

    #[test]
    fn pending_named_wait_from_retired_policy_is_refused_without_modification() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let conn = baseline_connection(&path);
        seed_supported_records(&conn);
        conn.execute_batch(
            "UPDATE issue SET state = 'waiting', close_reason = NULL, closed_at = NULL,
               waiting_reason = 'Retained named wait', check_interval = 60,
               next_check_at = '2026-11-20T10:01:00Z' WHERE id = 'trk-done';",
        )
        .unwrap();
        drop(conn);
        assert_eq!(
            project_preflight(&Connection::open(&path).unwrap())
                .unwrap_err()
                .code(),
            Code::UnsupportedDatabase
        );
        assert_refused_without_changes(&path, Code::UnsupportedDatabase);
    }

    #[test]
    fn project_migrations_preserve_evidence_but_never_create_an_installation() {
        let upgraded_dir = tempfile::tempdir().unwrap();
        let upgraded_path = upgraded_dir.path().join("trk.db");
        let conn = baseline_connection(&upgraded_path);
        seed_supported_records(&conn);
        // A table rebuild must preserve all non-legacy logical records exactly.
        let tables = [
            "actor",
            "epic",
            "dep",
            "link",
            "claim",
            "run",
            "run_session",
            "worker_attempt",
            "event",
            "accepted_wait",
            "queue_setting",
            "worker_setting",
        ];
        let before: Vec<_> = tables
            .iter()
            .map(|table| sql_rows(&conn, &format!("SELECT * FROM {table} ORDER BY rowid")))
            .collect();
        project_preflight(&conn).unwrap();
        conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
        let mut conn = conn;
        migrate(&mut conn, &upgraded_path, &migrations()).unwrap();
        assert_eq!(
            sql_rows(&conn, "PRAGMA foreign_key_check"),
            [] as [Vec<rusqlite::types::Value>; 0]
        );
        assert!(conn.prepare("SELECT waiting_check FROM issue").is_err());
        assert!(conn.prepare("SELECT last_check_exit FROM issue").is_err());
        assert!(conn.prepare("SELECT * FROM legacy_wait_result").is_err());
        let backups: Vec<_> = std::fs::read_dir(upgraded_dir.path().join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        let backup = Connection::open(&backups[0]).unwrap();
        assert_eq!(
            backup
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            PROJECT_BASELINE
        );
        assert!(
            backup
                .prepare("SELECT waiting_check, last_check_exit FROM issue")
                .is_ok()
        );
        for (table, records) in tables.iter().zip(&before) {
            let sql = format!("SELECT * FROM {table} ORDER BY rowid");
            assert_eq!(sql_rows(&conn, &sql), *records, "{table}");
            assert_eq!(sql_rows(&backup, &sql), *records, "backup {table}");
        }
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            29
        );
        drop(backup);
        drop(conn);
        assert_refused_without_changes(&upgraded_path, Code::UnsupportedDatabase);
    }

    #[test]
    fn fresh_install_preserves_historical_records_across_consumers_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut fresh = Store::install(
            &path,
            StoreOpts {
                now: Some("2026-11-20T11:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        seed_supported_records(fresh.conn());
        let schema = structural_schema(fresh.conn());
        {
            let database = &mut fresh;
            assert_eq!(
                database
                    .conn
                    .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                    .unwrap(),
                schema_version()
            );
            let issue = database.read(None, |ctx| ctx.issue("trk-old")).unwrap();
            assert_eq!(issue.title, "Existing issue");
            assert_eq!(issue.epic.as_deref(), Some("baseline"));
            assert_eq!(
                database
                    .read(None, |ctx| ctx.show("trk-old", With::default()))
                    .unwrap()["difficulty"],
                "hard"
            );
            assert_eq!(
                database
                    .read(None, |ctx| ctx.blocked_by("trk-old"))
                    .unwrap(),
                [] as [String; 0]
            );
            assert_eq!(
                database.read(None, |ctx| ctx.claims("trk-old")).unwrap()[0].id,
                9
            );
            let runs = database
                .read(None, |ctx| ctx.run_history("trk-old"))
                .unwrap();
            assert_eq!(runs[0].terminal.as_deref(), Some("preserved-terminal"));
            assert_eq!(runs[0].outcome.as_deref(), Some("released"));
            assert!(
                database
                    .read(None, |ctx| ctx.worker_attempts("bugs"))
                    .unwrap()
                    .is_empty()
            );
            let queue = database
                .read(None, |ctx: &crate::Ctx<'_>| ctx.queue_setting())
                .unwrap();
            assert!(!queue.enabled);
            assert_eq!(queue.set_by.as_deref(), Some("human:alice@example.com"));
            let worker = database
                .read(None, |ctx| ctx.worker_setting("bugs"))
                .unwrap();
            assert!(!worker.enabled);
            assert_eq!(worker.set_by.as_deref(), Some("human:alice@example.com"));
            let wait = database
                .read(None, |ctx| ctx.accepted_wait("trk-wait"))
                .unwrap()
                .unwrap();
            assert_eq!(wait.wait_id, "manual-wait");
            assert_eq!(wait.revision, 2);
            for (wait_id, issue) in [
                ("completed-gate", "trk-done"),
                ("superseded-gate", "trk-wait"),
            ] {
                let historical = database.read(None, |ctx| ctx.wait_record(wait_id)).unwrap();
                assert_eq!(historical.wait_id, wait_id);
                let crate::waits::WaitPayload::Gated { gate } = historical.payload else {
                    panic!("historical gate evidence changed kind");
                };
                assert_eq!(gate.definition_fingerprint, "retired-policy-v26");
                assert_eq!(gate.inputs["issue"], issue);
            }
            assert_eq!(wait.pending_work, "Discuss legacy_shell wording");
            let history = database.read(None, |ctx| ctx.events("trk-old")).unwrap();
            assert_eq!(history[0].seq, 7);
            assert_eq!(history[1].seq, 41);
            assert_eq!(
                database.read(None, |ctx| ctx.notes("trk-old")).unwrap()[0]["body"],
                "preserved searchable reply"
            );
            assert_eq!(
                database
                    .read(None, |ctx| ctx.list("text~searchable", None, None))
                    .unwrap()
                    .len(),
                1
            );
            let seq = database
                .write("human:alice@example.com", false, |ctx| {
                    ctx.note("trk-old", "another searchable reply", Some(41))
                })
                .unwrap();
            assert_eq!(seq, 42);
            let after = database.read(None, |ctx| ctx.events("trk-old")).unwrap();
            assert_eq!(&after[..history.len()], history.as_slice());
            assert_eq!(
                after.last().unwrap().payload,
                json!({"body":"another searchable reply","amends":41})
            );
            assert_eq!(
                database
                    .conn
                    .query_row(
                        "SELECT count(*) FROM search WHERE search MATCH 'searchable'",
                        [],
                        |row| row.get::<_, i64>(0)
                    )
                    .unwrap(),
                2
            );
            database
                .conn
                .execute(
                    "UPDATE issue SET title = 'Renamed searchable issue' WHERE id = 'trk-old'",
                    [],
                )
                .unwrap();
            assert_eq!(
                database
                    .read(None, |ctx| ctx.list("text~Renamed", None, None))
                    .unwrap()
                    .len(),
                1
            );
            database
                .conn
                .execute(
                    "UPDATE epic SET name = 'renamed' WHERE name = 'baseline'",
                    [],
                )
                .unwrap();
            assert_eq!(
                database
                    .read(None, |ctx| ctx.issue("trk-old"))
                    .unwrap()
                    .epic
                    .as_deref(),
                Some("renamed")
            );
            for sql in [
                "UPDATE event SET payload = '{}'",
                "DELETE FROM event",
                "DELETE FROM issue",
                "UPDATE issue SET epic = 'missing'",
                "UPDATE issue SET difficulty = 'unknown'",
                "UPDATE issue SET blocker_mode = 'invalid'",
                "UPDATE issue SET state = 'closed' WHERE id = 'trk-old'",
                "UPDATE issue SET waiting_reason = 'invalid' WHERE id = 'trk-old'",
                "INSERT INTO dep(src, dst, created_by, created_at) VALUES ('missing', 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z')",
            ] {
                assert!(database.conn.execute(sql, []).is_err(), "{sql}");
            }
            assert_eq!(
                sql_rows(database.conn(), "PRAGMA foreign_key_check"),
                [] as [Vec<rusqlite::types::Value>; 0]
            );
        }
        drop(fresh);
        let reopened = Store::open_read_only(&path, StoreOpts::default()).unwrap();
        assert_eq!(schema, structural_schema(reopened.conn()));
        assert_eq!(
            reopened
                .read(None, |ctx| ctx.issue("trk-old"))
                .unwrap()
                .title,
            "Renamed searchable issue"
        );
        drop(reopened);
        Store::install(&path, StoreOpts::default()).unwrap();
        assert!(!dir.path().join("backups").exists());
    }

    #[test]
    fn unsupported_databases_are_rejected_before_any_files_change() {
        for version in [
            -1,
            0,
            1,
            i64::from(MIN_SCHEMA_VERSION) - 1,
            i64::from(schema_version()) + 1,
        ] {
            for populated in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("trk.db");
                let conn = Connection::open(&path).unwrap();
                if populated {
                    conn.execute_batch("CREATE TABLE preserved(value TEXT); INSERT INTO preserved VALUES ('do not touch');").unwrap();
                }
                conn.pragma_update(None, "user_version", version).unwrap();
                drop(conn);
                std::fs::write(dir.path().join("operator-note"), "keep").unwrap();
                let expected = if version > i64::from(schema_version()) {
                    Code::NewerDatabase
                } else {
                    Code::UnsupportedDatabase
                };
                assert_refused_without_changes(&path, expected);
            }
        }
        // An existing zero-byte file is not an absent, installable database.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        std::fs::write(&path, []).unwrap();
        assert_refused_without_changes(&path, Code::UnsupportedDatabase);
    }

    #[test]
    fn unsupported_version_in_uncheckpointed_wal_is_rejected_without_changes() {
        for version in [
            -1,
            0,
            1,
            i64::from(MIN_SCHEMA_VERSION) - 1,
            i64::from(schema_version()) + 1,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let raw = baseline_connection(&path);
            seed_legacy_database(&raw);
            raw.pragma_update(None, "journal_mode", "WAL").unwrap();
            raw.pragma_update(None, "wal_autocheckpoint", 0).unwrap();
            raw.execute_batch("PRAGMA wal_checkpoint(TRUNCATE)")
                .unwrap();
            let main_database = std::fs::read(&path).unwrap();
            raw.pragma_update(None, "user_version", version).unwrap();
            // Keep the writer and its current read snapshot alive. The database
            // header on disk still says 26; admission must observe the WAL version.
            raw.execute_batch("BEGIN").unwrap();
            assert_eq!(
                raw.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                    .unwrap(),
                version
            );
            assert_eq!(std::fs::read(&path).unwrap(), main_database);
            let expected = if version > i64::from(schema_version()) {
                Code::NewerDatabase
            } else {
                Code::UnsupportedDatabase
            };
            assert_refused_without_changes(&path, expected);
            raw.execute_batch("ROLLBACK").unwrap();
        }
    }

    #[test]
    fn project_versions_and_restamped_layouts_are_not_installations() {
        for version in PROJECT_BASELINE..=schema_version() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let mut conn = baseline_connection(&path);
            seed_supported_records(&conn);
            conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
            let steps = migrations();
            Migrations::from_slice(&steps[..(version as usize).min(steps.len())])
                .to_latest(&mut conn)
                .unwrap();
            if version == schema_version() {
                // Simulate a damaged/restamped project database, not a migration.
                conn.pragma_update(None, "user_version", version).unwrap();
            }
            drop(conn);
            assert_refused_without_changes(&path, Code::UnsupportedDatabase);
            if version == schema_version() {
                let conn = Connection::open(&path).unwrap();
                conn.pragma_update(None, "application_id", INSTALLATION_ID)
                    .unwrap();
                drop(conn);
                assert_refused_without_changes(&path, Code::UnsupportedDatabase);
            }
        }
    }

    #[test]
    fn incompatible_wait_evidence_is_rejected_without_modification() {
        for evidence in [
            "UPDATE issue SET state = 'waiting', waiting_check = 'true'",
            "UPDATE issue SET state = 'waiting', waiting_check = ''",
            "UPDATE issue SET last_check_exit = 0",
            "UPDATE issue SET last_check_exit = 1",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":\"legacy_shell\",\"condition\":\"true\"}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":\"manual\",\"legacy_record\":{}}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":\"manual\",\"legacy_record\":null}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":null}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":\"future_wait\"}')",
            "INSERT INTO accepted_wait(wait_id, issue_id, revision, snapshot) VALUES ('legacy', 'trk-old', 1, '{\"kind\":\"manual\"}');
             INSERT INTO legacy_wait_result(result_id, wait_id, snapshot) VALUES ('result', 'legacy', '{}')",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let conn = baseline_connection(&path);
            seed_legacy_database(&conn);
            conn.execute_batch(evidence).unwrap();
            assert_eq!(project_preflight(&conn).unwrap_err().code(), Code::UnsupportedDatabase);
            drop(conn);
            assert_refused_without_changes(&path, Code::UnsupportedDatabase);
        }
    }

    #[test]
    fn live_ownership_is_rejected_before_migration_or_lease_sweeping() {
        for phase in [
            "claim",
            "reserved",
            "launching",
            "started",
            "waiting",
            "worker",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let conn = baseline_connection(&path);
            seed_legacy_database(&conn);
            conn.execute_batch(
                "UPDATE issue SET state = 'claimed' WHERE id = 'trk-old';
                 INSERT INTO claim(id, issue_id, actor, claimed_at, lease_until)
                 VALUES (9, 'trk-old', 'human:alice@example.com',
                   '2026-11-20T09:00:00Z', '2026-11-20T09:30:00Z');",
            )
            .unwrap();
            if phase != "claim" {
                // Released claims isolate the durable-run and worker guards.
                conn.execute_batch(
                    "UPDATE claim SET released_at = '2026-11-20T10:00:00Z', release_reason = 'waiting';
                     UPDATE issue SET state = 'waiting';",
                )
                .unwrap();
                if phase == "worker" {
                    conn.execute(
                        "INSERT INTO worker_attempt(id, worker, issue, actor, claim, phase, pid, created_at)
                         VALUES ('live-attempt', 'bugs', 'trk-old', 'human:alice@example.com', 9,
                           'started', ?1, '2026-11-20T10:00:00Z')",
                        [std::process::id()],
                    )
                    .unwrap();
                } else {
                    conn.execute(
                        "INSERT INTO run(id, issue_id, actor, authority_generation, current_claim, phase, created_at)
                         VALUES ('live-run', 'trk-old', 'human:alice@example.com', 1, 9, ?1, '2026-11-20T10:00:00Z')",
                        [phase],
                    )
                    .unwrap();
                    conn.execute(
                        "UPDATE claim SET run_id = 'live-run', authority_generation = 1",
                        [],
                    )
                    .unwrap();
                }
            }
            assert_eq!(project_preflight(&conn).unwrap_err().code(), Code::Busy);
            drop(conn);
            assert_refused_without_changes(&path, Code::UnsupportedDatabase);
        }
    }

    #[test]
    fn queue_ownership_is_rejected_before_migration() {
        for owner in ["lock", "watch"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let conn = baseline_connection(&path);
            seed_legacy_database(&conn);
            let now = "2026-11-20T10:00:00Z";
            if owner == "lock" {
                conn.execute(
                    "INSERT INTO check_lock(id, pid, started_at) VALUES (1, ?1, ?2)",
                    params![std::process::id(), now],
                )
                .unwrap();
            } else {
                conn.execute(
                    "INSERT INTO check_watch(pid, started_at, heartbeat_at) VALUES (?1, ?2, ?2)",
                    params![std::process::id(), now],
                )
                .unwrap();
            }
            assert_eq!(project_preflight(&conn).unwrap_err().code(), Code::Busy);
            drop(conn);
            assert_refused_without_changes(&path, Code::UnsupportedDatabase);
        }
    }

    #[test]
    fn enabled_automation_and_recoverable_sessions_prevent_migration() {
        for evidence in [
            "UPDATE queue_setting SET enabled = 1",
            "UPDATE worker_setting SET enabled = 1",
            "UPDATE queue_supervisor SET supervisor = '{\"pid\":1,\"host\":\"remote\"}'",
            "UPDATE run SET outcome = 'expired' WHERE id = 'historical-run';
             UPDATE run_session SET revoked = 0, pid = 1, birth = 'preserved-birth', host = 'remote'",
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let conn = baseline_connection(&path);
            seed_supported_records(&conn);
            conn.execute_batch(evidence).unwrap();
            assert_eq!(project_preflight(&conn).unwrap_err().code(), Code::Busy);
            drop(conn);
            assert_refused_without_changes(&path, Code::UnsupportedDatabase);
        }
    }

    #[test]
    fn fresh_install_preserves_worker_ownership_through_wait_and_resume() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut store = Store::install(&path, StoreOpts::default()).unwrap();
        let owner = "agent:omp:migrated-worker";
        let issue = store
            .write("human:alice@example.com", false, |ctx| {
                ctx.create(NewIssue {
                    title: "Worker lifecycle".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let attempt = store
            .write(owner, false, |ctx| {
                ctx.reserve_worker("bugs", 1, &issue, ClaimOpts::default())
            })
            .unwrap()
            .unwrap();
        store
            .write(owner, false, |ctx| {
                ctx.worker_phase(&attempt.id, "launching")?;
                ctx.worker_phase(&attempt.id, "started")?;
                ctx.wait(
                    &issue,
                    WaitOpts {
                        reason: Some("Decision".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let restored = store
            .write(owner, false, |ctx| ctx.resume_chat(&issue, "Continue"))
            .unwrap();
        let attempts = store.read(None, |ctx| ctx.worker_attempts("bugs")).unwrap();
        assert_eq!(attempts[0].id, attempt.id);
        assert_eq!(attempts[0].claim, restored.id);
        store
            .write(owner, false, |ctx| ctx.release_claim(&issue, false, None))
            .unwrap();
        assert!(
            store
                .read(None, |ctx| ctx.worker_attempts("bugs"))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn latest_schema_supports_attributed_queue_settings_without_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        let mut store = Store {
            conn,
            opts: StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        };
        assert_eq!(
            store
                .read(None, |c: &crate::Ctx<'_>| c.queue_setting())
                .unwrap(),
            crate::queue::QueueSetting {
                enabled: false,
                set_by: None,
                set_at: None,
            }
        );
        assert!(
            store
                .read(None, |c: &crate::Ctx<'_>| c.queue_supervisor())
                .unwrap()
                .is_none()
        );
        assert!(
            store
                .read(None, |c: &crate::Ctx<'_>| c.queue_failure())
                .unwrap()
                .is_none()
        );
        let enabled = store
            .write("human:alice@example.com", false, |c| {
                c.set_queue_enabled(true)
            })
            .unwrap();
        assert!(enabled.enabled);
        assert_eq!(enabled.set_by.as_deref(), Some("human:alice@example.com"));
        assert_eq!(enabled.set_at.as_deref(), Some("2026-11-20T10:00:00Z"));
        let events = store
            .read(None, |c: &crate::Ctx<'_>| c.all_events())
            .unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].payload,
            json!({"queue": {"from": false, "to": true}})
        );
    }

    #[test]
    fn latest_schema_supports_worker_intent_and_queue_watch_options_without_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        let mut store = Store {
            conn,
            opts: StoreOpts::default(),
        };
        assert_eq!(
            store
                .read(None, |ctx: &crate::Ctx<'_>| ctx.worker_settings())
                .unwrap(),
            [] as [crate::worker::WorkerSetting; 0]
        );
        store
            .write("human:alice", false, |ctx| {
                ctx.set_worker_enabled("bugs", true)?;
                ctx.set_queue_watch_options("5s", true)
            })
            .unwrap();
        assert!(
            store
                .read(None, |ctx| ctx.worker_setting("bugs"))
                .unwrap()
                .enabled
        );
        assert_eq!(
            store
                .read(None, |ctx: &crate::Ctx<'_>| ctx.queue_watch_options())
                .unwrap(),
            ("5s".into(), true)
        );
    }

    #[test]
    fn latest_schema_supports_watchers_without_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        conn.execute_batch(
            "INSERT INTO check_watch (pid, started_at, heartbeat_at)
             VALUES (41, '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');
             INSERT INTO check_watch (pid, host, started_at, heartbeat_at)
             VALUES (41, 'other-host', '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');",
        )
        .unwrap();
        assert_eq!(
            conn.query_row("SELECT count(*) FROM check_watch", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert!(
            conn.execute(
                "INSERT INTO check_watch (pid, started_at, heartbeat_at)
             VALUES (41, '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z')",
                [],
            )
            .is_err()
        );
    }

    fn seed_legacy_database(conn: &Connection) {
        conn.execute_batch(
            "INSERT INTO actor(id, kind, first_seen)
             VALUES ('human:alice@example.com', 'human', '2026-11-20T10:00:00Z');
             INSERT INTO issue(id, title, created_by, created_at, updated_at)
             VALUES ('trk-old', 'Existing issue', 'human:alice@example.com',
                     '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');
             INSERT INTO event(seq, issue_id, actor, at, op)
             VALUES (7, 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z', 'create');
             INSERT INTO event(seq, issue_id, actor, at, op, payload)
             VALUES (41, 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z',
                     'note', '{\"body\":\"preserved searchable reply\"}');",
        )
        .unwrap();
    }

    #[test]
    fn open_requires_an_installed_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(".trk/trk.db");
        let error = Store::open(&path, StoreOpts::default()).err().unwrap();
        assert_eq!(error.code(), Code::NotInstalled);
        assert!(!path.exists());
        Store::install(&path, StoreOpts::default()).unwrap();
        Store::open(&path, StoreOpts::default()).unwrap();
        assert!(!path.with_file_name("backups").exists());
    }

    #[test]
    fn failed_migration_preserves_database_and_backup() {
        for version in [0, 1] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("trk.db");
            let mut conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch(
                "CREATE TABLE existing(value TEXT);
                 INSERT INTO existing VALUES ('preserved');",
            )
            .unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();
            let broken = [
                M::up("CREATE TABLE existing(value TEXT);"),
                M::up(
                    "UPDATE existing SET value = 'lost';
                     CREATE TABLE partial(value TEXT);
                     INSERT INTO missing VALUES (1);",
                ),
            ];
            assert!(migrate(&mut conn, &path, &broken).is_err());
            let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .collect();
            assert_eq!(backups.len(), 1);
            let backup = Connection::open(&backups[0]).unwrap();
            for database in [&conn, &backup] {
                assert_eq!(
                    database
                        .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                        .unwrap(),
                    version
                );
                assert_eq!(
                    database
                        .query_row("SELECT value FROM existing", [], |r| r.get::<_, String>(0))
                        .unwrap(),
                    "preserved"
                );
                assert_eq!(
                    database
                        .query_row(
                            "SELECT count(*) FROM sqlite_schema WHERE name = 'partial'",
                            [],
                            |r| r.get::<_, u32>(0),
                        )
                        .unwrap(),
                    0
                );
            }
        }
    }

    #[test]
    fn failed_later_step_rolls_back_all_steps_and_backup_can_be_restored() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let steps = [
            M::up("CREATE TABLE existing(value TEXT); INSERT INTO existing VALUES ('preserved');"),
            M::up(
                "ALTER TABLE existing ADD COLUMN added TEXT;
                   UPDATE existing SET added = 'second step';",
            ),
            M::up(
                "CREATE TABLE ordered AS SELECT added FROM existing;
                   UPDATE existing SET value = 'upgraded';",
            ),
            M::up("UPDATE existing SET value = 'lost'; INSERT INTO missing VALUES (1);"),
        ];
        let mut conn = Connection::open(&path).unwrap();
        Migrations::from_slice(&steps[..1])
            .to_latest(&mut conn)
            .unwrap();
        assert!(migrate(&mut conn, &path, &steps).is_err());
        let backup_path = dir.path().join("backups/trk.db.migration-pending.db");
        let backup = Connection::open(&backup_path).unwrap();
        for database in [&conn, &backup] {
            assert_eq!(
                database
                    .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                    .unwrap(),
                1
            );
            assert_eq!(
                database
                    .query_row("SELECT value FROM existing", [], |row| row
                        .get::<_, String>(0))
                    .unwrap(),
                "preserved"
            );
            assert!(database.prepare("SELECT added FROM existing").is_err());
            assert!(database.prepare("SELECT * FROM ordered").is_err());
            assert_eq!(
                database
                    .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                    .unwrap(),
                "ok"
            );
        }
        drop(backup);
        drop(conn);
        let restored_path = dir.path().join("restored.db");
        std::fs::copy(&backup_path, &restored_path).unwrap();
        for database_path in [&path, &restored_path] {
            let mut recovered = Connection::open(database_path).unwrap();
            migrate(&mut recovered, database_path, &steps[..3]).unwrap();
            assert_eq!(
                recovered
                    .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                    .unwrap(),
                3
            );
            assert_eq!(
                recovered
                    .query_row("SELECT value FROM existing", [], |row| row
                        .get::<_, String>(0))
                    .unwrap(),
                "upgraded"
            );
            assert_eq!(
                recovered
                    .query_row("SELECT added FROM ordered", [], |row| row
                        .get::<_, String>(0))
                    .unwrap(),
                "second step"
            );
        }
    }

    #[test]
    fn failed_migration_retries_preserve_history_until_success() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let directory = dir.path().join("backups");
        let pending = directory.join("trk.db.migration-pending.db");
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        let steps = [
            M::up("CREATE TABLE existing(value TEXT); INSERT INTO existing VALUES ('current');"),
            M::up("ALTER TABLE existing ADD COLUMN added TEXT;"),
        ];
        Migrations::from_slice(&steps[..1])
            .to_latest(&mut conn)
            .unwrap();
        std::fs::create_dir(&directory).unwrap();
        let old: Vec<_> = (0..AUTOMATIC_BACKUP_LIMIT)
            .map(|i| {
                let backup =
                    directory.join(format!("trk.db.migration-{i:020}-0000000000000000.db"));
                conn.execute("UPDATE existing SET value = ?1", [format!("history-{i}")])
                    .unwrap();
                conn.execute("VACUUM INTO ?1", [backup.to_string_lossy()])
                    .unwrap();
                backup
            })
            .collect();
        let manual = directory.join("manual.db");
        conn.execute("VACUUM INTO ?1", [manual.to_string_lossy()])
            .unwrap();
        let manual_bytes = std::fs::read(&manual).unwrap();
        conn.execute("UPDATE existing SET value = 'current'", [])
            .unwrap();
        drop(conn);

        let broken = [
            M::up("CREATE TABLE existing(value TEXT);"),
            M::up(
                "UPDATE existing SET value = 'lost';
                 CREATE TABLE partial(value TEXT);
                 INSERT INTO missing VALUES (1);",
            ),
        ];
        let value = |path: &Path| {
            let conn =
                Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
                    .unwrap();
            assert_eq!(
                conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                    .unwrap(),
                1
            );
            assert!(conn.prepare("SELECT added FROM existing").is_err());
            assert!(conn.prepare("SELECT * FROM partial").is_err());
            conn.query_row("SELECT value FROM existing", [], |r| r.get::<_, String>(0))
                .unwrap()
        };
        // More ordinary opens than the historical retention limit must not age it.
        for _ in 0..AUTOMATIC_BACKUP_LIMIT + 2 {
            let mut conn = Connection::open(&path).unwrap();
            assert!(migrate(&mut conn, &path, &broken).is_err());
            assert_eq!(value(&path), "current");
            assert_eq!(value(&pending), "current");
            for (i, backup) in old.iter().enumerate() {
                assert_eq!(value(backup), format!("history-{i}"));
            }
            assert_eq!(
                std::fs::read_dir(&directory).unwrap().count(),
                AUTOMATIC_BACKUP_LIMIT + 2
            );
            assert_eq!(std::fs::read(&manual).unwrap(), manual_bytes);
        }

        // Refresh the pending copy when an operator repairs the input.
        let mut conn = Connection::open(&path).unwrap();
        conn.execute("UPDATE existing SET value = 'repaired'", [])
            .unwrap();
        assert!(migrate(&mut conn, &path, &broken).is_err());
        assert_eq!(value(&pending), "repaired");
        migrate(&mut conn, &path, &steps).unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            2
        );
        assert!(!pending.exists());
        assert!(!old[0].exists());
        for (i, backup) in old.iter().enumerate().skip(1) {
            assert_eq!(value(backup), format!("history-{i}"));
        }
        let entries: Vec<_> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries.len(), AUTOMATIC_BACKUP_LIMIT + 1);
        let promoted = entries
            .iter()
            .find(|backup| !old.contains(backup) && **backup != manual)
            .unwrap();
        assert_eq!(value(promoted), "repaired");
        assert_eq!(std::fs::read(&manual).unwrap(), manual_bytes);
    }

    #[test]
    fn backup_failure_prevents_migration() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = [
            M::up("CREATE TABLE existing(value TEXT);"),
            M::up("ALTER TABLE existing ADD COLUMN added TEXT;"),
        ];
        Migrations::from_slice(&steps[..1])
            .to_latest(&mut conn)
            .unwrap();
        std::fs::write(dir.path().join("backups"), "not a directory").unwrap();
        assert!(migrate(&mut conn, &path, &steps).is_err());
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert!(conn.prepare("SELECT added FROM existing").is_err());
    }

    #[test]
    fn migration_prunes_only_automatic_backups_and_keeps_current_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = [
            M::up("CREATE TABLE existing(value TEXT);"),
            M::up("ALTER TABLE existing ADD COLUMN added TEXT;"),
        ];
        Migrations::from_slice(&steps[..1])
            .to_latest(&mut conn)
            .unwrap();
        let directory = dir.path().join("backups");
        std::fs::create_dir(&directory).unwrap();
        let manual = directory.join("manual.db");
        let unrelated =
            directory.join("other.db.migration-00000000000000000000-0000000000000000.db");
        let malformed = directory.join("trk.db.migration-keep.db");
        for path in [&manual, &unrelated, &malformed] {
            std::fs::write(path, "keep").unwrap();
        }
        // Future timestamps exercise retention when the system clock goes backwards.
        let old: Vec<_> = (0..7)
            .map(|i| {
                directory.join(format!(
                    "trk.db.migration-9000000000000000000{i}-0000000000000000.db"
                ))
            })
            .collect();
        for path in &old {
            std::fs::write(path, "old automatic backup").unwrap();
        }
        migrate(&mut conn, &path, &steps).unwrap();
        for (index, path) in old.iter().enumerate() {
            assert_eq!(path.exists(), index >= 3);
        }
        for path in [&manual, &unrelated, &malformed] {
            assert_eq!(std::fs::read_to_string(path).unwrap(), "keep");
        }
        let entries: Vec<_> = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(entries.len(), AUTOMATIC_BACKUP_LIMIT + 3);
        let current = entries
            .iter()
            .find(|path| !old.contains(path) && ![&manual, &unrelated, &malformed].contains(path))
            .unwrap();
        let backup = Connection::open(current).unwrap();
        assert_eq!(
            backup
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert!(backup.prepare("SELECT added FROM existing").is_err());
    }

    #[test]
    fn latest_schema_supports_epics_without_migrations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "INSERT INTO epic(name, created_by, created_at)
             VALUES ('fresh-epic', 'human:alice@example.com', '2026-11-20T10:00:00Z');
             UPDATE issue SET epic = 'fresh-epic';
             UPDATE epic SET name = 'renamed';
             INSERT INTO event(actor, at, op)
             VALUES ('human:alice@example.com', '2026-11-20T10:00:00Z', 'resume_chat'),
                    ('human:alice@example.com', '2026-11-20T10:00:00Z', 'epic_create'),
                    ('human:alice@example.com', '2026-11-20T10:00:00Z', 'epic_rename'),
                    ('human:alice@example.com', '2026-11-20T10:00:00Z', 'epic_archive');",
        )
        .unwrap();
        let issue = conn
            .query_row(
                &format!("SELECT {ISSUE_COLS} FROM issue i"),
                [],
                row_to_issue,
            )
            .unwrap();
        assert_eq!(issue.epic.as_deref(), Some("renamed"));
        assert_eq!(issue.blocker_mode, BlockerMode::All);
        conn.execute("UPDATE issue SET blocker_mode = 'any'", [])
            .unwrap();
        assert!(
            conn.execute("UPDATE issue SET blocker_mode = 'invalid'", [])
                .is_err()
        );
        for name in ["", "Invalid", "9invalid", "invalid_name", "two words"] {
            assert!(
                conn.execute(
                    "INSERT INTO epic(name, created_by, created_at)
                     VALUES (?1, 'human:alice@example.com', '2026-11-20T10:00:00Z')",
                    [name],
                )
                .is_err()
            );
        }
        assert!(
            conn.execute(
                "INSERT INTO epic(name, created_by, created_at)
                 VALUES ('missing-actor', 'human:missing', '2026-11-20T10:00:00Z')",
                [],
            )
            .is_err()
        );
        assert!(
            conn.execute("UPDATE issue SET epic = 'missing'", [])
                .is_err()
        );
        assert!(conn.execute("UPDATE event SET op = 'note'", []).is_err());
        assert!(conn.execute("DELETE FROM event", []).is_err());
    }

    #[test]
    fn older_executable_refuses_newer_database_without_losing_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let actor = "agent:omp:upgrade";
        let opts = StoreOpts {
            now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
            ..Default::default()
        };
        let mut store = Store::install(&path, opts.clone()).unwrap();
        let id = store
            .write("human:alice@example.com", false, |c| {
                c.create(NewIssue {
                    title: "Preserve this issue".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        store
            .write(actor, false, |c| c.claim(&id, ClaimOpts::default()))
            .unwrap();
        let before = store.read(None, |c| c.show(&id, With::default())).unwrap();
        drop(store);

        // Another, newer executable has advanced this database past what this
        // one knows.
        let supported = schema_version();
        let raw = Connection::open(&path).unwrap();
        raw.pragma_update(None, "user_version", supported + 1)
            .unwrap();
        let error = Store::open(&path, opts.clone()).err().unwrap();
        assert_eq!(error.code(), Code::NewerDatabase);
        assert_eq!(error.to_json()["database_version"], supported + 1);
        assert_eq!(error.to_json()["supported_version"], supported);
        // Nothing was downgraded or reset.
        assert_eq!(
            raw.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            supported + 1
        );
        raw.pragma_update(None, "user_version", supported).unwrap();
        drop(raw);

        let mut recovered = Store::open(&path, opts).unwrap();
        assert_eq!(
            recovered
                .read(None, |c| c.show(&id, With::default()))
                .unwrap(),
            before
        );
        recovered
            .write(actor, false, |c| {
                c.release_claim(&id, false, Some("Recovered handoff"))
            })
            .unwrap();
        assert_eq!(
            recovered.read(None, |c| c.issue(&id)).unwrap().state,
            State::Open
        );
    }
}
