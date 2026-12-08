//! `Store`: the only code that writes to the database.
//!
//! Every mutating command is one `BEGIN IMMEDIATE` transaction: expire
//! leases, validate, check claims, write rows, append events, commit. Reads
//! use deferred transactions.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use rusqlite_migration::{M, MigrationDefinitionError, Migrations};
use serde_json::{Value, json};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::*;

pub const ISSUE_COLS: &str = "i.id, i.state, i.title, i.description, \
     i.priority, i.type, i.close_reason, i.waiting_reason, i.waiting_check, i.check_interval, \
     i.next_check_at, i.last_check_at, i.last_check_exit, i.wait_cwd, i.created_by, i.created_at, \
     i.updated_at, i.closed_at, i.wake_count, i.epic, i.waiting_on_pass, i.blocker_mode, i.difficulty, i.content, i.tags";

#[derive(Debug, Clone)]
pub struct StoreOpts {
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
    /// Installed launchers usable by automatic wake routing; None skips admission checks.
    pub routable_launchers: Option<Vec<String>>,
    /// Prefix of new issue ids: `<prefix>-<base32>`.
    pub prefix: String,
    /// Type assigned to issues created without an explicit type.
    pub default_type: String,
    /// Project type names accepted when creating an issue or setting its type.
    /// Callers supply names from `.trk/types/*.toml`; reads do not validate them.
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
            now: None,
            agent_lease: jiff::SignedDuration::from_mins(30),
            check_interval: jiff::SignedDuration::from_mins(5),
            max_wakes: 5,
            chat_resume: true,
            routable_launchers: None,
            prefix: "trk".into(),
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
    /// Open the project's database. It must exist: `trk install` creates it.
    pub fn open(path: &Path, opts: StoreOpts) -> Result<Store> {
        if !path.is_file() {
            return Err(Error::new(
                Code::NotInstalled,
                format!("no trk database at {}", path.display()),
            )
            .with_hint("run `trk install` in the project's root directory"));
        }
        Self::connect(path, opts)
    }

    /// Open a current-schema database without migrations or write transactions.
    /// Long-lived observers must not upgrade the database as a side effect.
    pub fn open_read_only(path: &Path, opts: StoreOpts) -> Result<Store> {
        if !path.is_file() {
            return Err(Error::new(
                Code::NotInstalled,
                format!("no trk database at {}", path.display()),
            )
            .with_hint("run `trk install` in the project's root directory"));
        }
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        register_time_collation(&conn)?;
        let version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        let supported = migrations().len() as u32;
        if version != supported {
            return Err(Error::new(
                if version > supported {
                    Code::NewerDatabase
                } else {
                    Code::NotInstalled
                },
                format!(
                    "{} has SQLite migration version {version}; expected {supported}",
                    path.display()
                ),
            )
            .with_hint("upgrade trk and run `trk install` before observing this database"));
        }
        Ok(Store { conn, opts })
    }

    /// `trk install`: create the database if it is missing, then open it.
    pub fn install(path: &Path, opts: StoreOpts) -> Result<Store> {
        if let Some(dir) = path.parent()
            && !dir.as_os_str().is_empty()
        {
            std::fs::create_dir_all(dir)?;
        }
        Self::connect(path, opts)
    }

    fn connect(path: &Path, opts: StoreOpts) -> Result<Store> {
        check_prefix(&opts.prefix)?;
        let mut conn = Connection::open(path)?;
        register_time_collation(&conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // Table-rebuilding migrations validate foreign keys before committing.
        conn.pragma_update(None, "foreign_keys", "OFF")?;
        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        migrate(&mut conn, path, &migrations())?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        Ok(Store { conn, opts })
    }

    pub fn now(&self) -> jiff::Timestamp {
        self.opts.now.unwrap_or_else(jiff::Timestamp::now)
    }

    pub fn conn(&self) -> &Connection {
        &self.conn
    }

    /// Run `f` in a deferred (read) transaction.
    pub fn read<T>(&self, actor: Option<&str>, f: impl FnOnce(&Ctx) -> Result<T>) -> Result<T> {
        let tx = self.conn.unchecked_transaction()?;
        let actor = actor.map(ActorId::parse).transpose()?;
        let ctx = Ctx {
            conn: &tx,
            now: self.now(),
            actor,
            opts: &self.opts,
        };
        let out = f(&ctx)?;
        drop(ctx);
        tx.commit()?;
        Ok(out)
    }

    /// Run `f` in one `BEGIN IMMEDIATE` transaction. With `dry_run` every
    /// check runs and the transaction is rolled back.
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

    /// `trk backup`: a consistent copy via `VACUUM INTO`.
    pub fn backup(&self, path: &Path) -> Result<()> {
        if path.exists() {
            return Err(bad_args(format!("{} already exists", path.display())));
        }
        self.conn
            .execute("VACUUM INTO ?1", params![path.to_string_lossy()])?;
        Ok(())
    }
}

fn migrate(conn: &mut Connection, path: &Path, migrations: &[M<'_>]) -> Result<()> {
    let database_version: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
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
        result => {
            result?;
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

/// Latest SQLite migration version supported by this binary; opens no database.
pub fn schema_version() -> u32 {
    migrations().len() as u32
}

fn migrations() -> [M<'static>; 26] {
    [
        M::up(include_str!("schema_v1.sql")),
        M::up(include_str!("resume_chat.sql")).foreign_key_check(),
        M::up(include_str!("epics.sql")).foreign_key_check(),
        M::up(include_str!("gc.sql")).foreign_key_check(),
        M::up(include_str!("gc_sessions.sql")),
        M::up(include_str!("drop_inbox.sql")).foreign_key_check(),
        M::up(
            "ALTER TABLE issue ADD COLUMN waiting_on_pass TEXT NOT NULL DEFAULT 'close' CHECK (waiting_on_pass IN ('close', 'wake'));",
        ),
        M::up(include_str!("check_watch.sql")),
        M::up(include_str!("check_runs.sql")),
        M::up(
            "ALTER TABLE check_run ADD COLUMN wake TEXT CHECK (wake IS NULL OR json_valid(wake));",
        ),
        M::up(include_str!("check_schedule.sql")),
        M::up(include_str!("queue_settings.sql")).foreign_key_check(),
        M::up(include_str!("queue_supervisor.sql")),
        M::up(include_str!("blocker_mode.sql")),
        M::up(include_str!("worker.sql")).foreign_key_check(),
        M::up(
            "ALTER TABLE issue ADD COLUMN difficulty TEXT CHECK (difficulty IN ('small', 'standard', 'hard'));",
        ),
        M::up(include_str!("issue_content.sql")),
        M::up(include_str!("worker_settings.sql")).foreign_key_check(),
        M::up(
            "ALTER TABLE worker_setting ADD COLUMN last_dispatch TEXT CHECK (last_dispatch IS NULL OR json_valid(last_dispatch));",
        ),
        M::up(include_str!("runs.sql")).foreign_key_check(),
        M::up(include_str!("rex.sql")).foreign_key_check(),
        M::up(include_str!("omp.sql")).foreign_key_check(),
        M::up(include_str!("run_session.sql")).foreign_key_check(),
        M::up(include_str!("inbox.sql")).foreign_key_check(),
        M::up(include_str!("waits.sql")).foreign_key_check(),
        M::up(
            "ALTER TABLE issue ADD COLUMN tags TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags) AND json_type(tags) = 'array');",
        ),
    ]
}

/// Issue id prefixes: a lowercase letter, then lowercase letters and digits.
pub fn check_prefix(prefix: &str) -> Result<()> {
    if prefix.starts_with(|c: char| c.is_ascii_lowercase())
        && prefix
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
    {
        return Ok(());
    }
    Err(Error::new(
        Code::ConfigInvalid,
        format!(
            "invalid issue id prefix '{prefix}': use lowercase letters and digits, starting with a letter"
        ),
    )
    .with_hint("set [issues] prefix in .trk/config.toml"))
}

// ----------------------------------------------------------------------
// Helpers on the transaction context
// ----------------------------------------------------------------------

impl<'a> Ctx<'a> {
    pub fn ts(&self) -> String {
        fmt_ts(self.now)
    }

    pub fn actor(&self) -> &ActorId {
        self.actor.as_ref().expect("write context has an actor")
    }

    pub fn actor_str(&self) -> String {
        self.actor().to_string()
    }

    pub fn event(&self, issue: Option<&str>, op: &str, payload: Value) -> Result<i64> {
        self.conn.execute(
            "INSERT INTO event (issue_id, actor, at, op, payload) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![issue, self.actor_str(), self.ts(), op, payload.to_string()],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// Insert the actor row if missing.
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
                    json!({"body": Self::restoration_note(issue_id, cause, "the resumed session's lease expired")}),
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

    /// Resolve a full id, or a unique prefix of an id or of its suffix.
    pub fn resolve_id(&self, s: &str) -> Result<String> {
        let s = s.trim();
        if s.is_empty() {
            return Err(bad_args("empty issue id"));
        }
        if let Some(id) = self
            .conn
            .query_row("SELECT id FROM issue WHERE id = ?1", [s], |r| {
                r.get::<_, String>(0)
            })
            .optional()?
        {
            return Ok(id);
        }
        let like = format!("{}%", s.replace('%', "").replace('_', "\\_"));
        let mut st = self.conn.prepare(
            "SELECT id FROM issue
             WHERE id LIKE ?1 ESCAPE '\\'
                OR substr(id, instr(id, '-') + 1) LIKE ?1 ESCAPE '\\'
             ORDER BY id LIMIT 11",
        )?;
        let ids: Vec<String> = st
            .query_map([&like], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        match ids.len() {
            0 => Err(not_found("issue", s)),
            1 => Ok(ids.into_iter().next().unwrap()),
            _ => Err(
                Error::new(Code::AmbiguousId, format!("'{s}' matches several issues"))
                    .with_detail("candidates", json!(ids))
                    .with_hint("use more characters of the id"),
            ),
        }
    }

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
    pub fn edges(&self, issue_id: &str, outgoing: bool) -> Result<Vec<Edge>> {
        let sql = if outgoing {
            "SELECT o.id, o.title, o.state, o.priority, o.epic, o.close_reason
             FROM dep d JOIN issue o ON o.id = d.dst WHERE d.src = ?1 ORDER BY o.id"
        } else {
            "SELECT o.id, o.title, o.state, o.priority, o.epic, o.close_reason
             FROM dep d JOIN issue o ON o.id = d.src WHERE d.dst = ?1 ORDER BY o.id"
        };
        let mut st = self.conn.prepare(sql)?;
        let v = st
            .query_map([issue_id], |r| {
                Ok(Edge {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    state: state_col(r, 2)?,
                    priority: r.get(3)?,
                    epic: r.get(4)?,
                    close_reason: r.get(5)?,
                })
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// The issue's links, oldest first.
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
        AND c.id = (SELECT max(latest.id) FROM claim latest WHERE latest.issue_id = c.issue_id)
    ))";

pub const CLAIM_COLS: &str = "c.id, c.issue_id, c.actor, a.on_behalf_of, c.claimed_at, c.lease_until, c.worktree, \
     c.host, c.agent, c.terminal, c.released_at, c.release_reason, c.launcher, c.run_id, c.authority_generation";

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

pub fn row_to_issue(r: &rusqlite::Row) -> rusqlite::Result<Issue> {
    Ok(Issue {
        id: r.get(0)?,
        state: state_col(r, 1)?,
        title: r.get(2)?,
        description: r.get(3)?,
        content: match r.get::<_, Option<String>>(23)? {
            Some(content) => serde_json::from_str(&content).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    23,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })?,
            None => crate::content::IssueContent::LegacyDescription { text: r.get(3)? },
        },
        priority: r.get(4)?,
        difficulty: r.get(22)?,
        issue_type: r.get(5)?,
        tags: serde_json::from_str(&r.get::<_, String>(24)?).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                24,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        close_reason: r.get(6)?,
        waiting_reason: r.get(7)?,
        waiting_check: r.get(8)?,
        check_interval: r.get(9)?,
        next_check_at: r.get(10)?,
        last_check_at: r.get(11)?,
        last_check_exit: r.get(12)?,
        wait_cwd: r.get(13)?,
        created_by: r.get(14)?,
        created_at: r.get(15)?,
        updated_at: r.get(16)?,
        closed_at: r.get(17)?,
        wake_count: r.get(18)?,
        epic: r.get(19)?,
        waiting_on_pass: {
            let action: String = r.get(20)?;
            match action.as_str() {
                "close" => OnPass::Close,
                "wake" => OnPass::Wake,
                _ => {
                    return Err(rusqlite::Error::FromSqlConversionFailure(
                        20,
                        rusqlite::types::Type::Text,
                        format!("unknown on_pass action '{action}'").into(),
                    ));
                }
            }
        },
        blocker_mode: {
            let mode: String = r.get(21)?;
            BlockerMode::parse(&mode).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    21,
                    rusqlite::types::Type::Text,
                    format!("unknown blocker mode '{mode}'").into(),
                )
            })?
        },
    })
}

impl crate::query::QueryCtx for Ctx<'_> {
    fn me(&self) -> Option<String> {
        self.actor.as_ref().map(|a| a.to_string())
    }
    fn now(&self) -> jiff::Timestamp {
        self.now
    }
    fn resolve_id(&self, s: &str) -> Result<String> {
        Ctx::resolve_id(self, s)
    }
}

// ----------------------------------------------------------------------
// Actors
// ----------------------------------------------------------------------

impl Ctx<'_> {
    pub fn actor_meta(&self, id: &str) -> Result<Value> {
        let m: Option<String> = self
            .conn
            .query_row("SELECT meta FROM actor WHERE id = ?1", [id], |r| r.get(0))
            .optional()?;
        Ok(m.map(|m| serde_json::from_str(&m).unwrap_or(json!({})))
            .unwrap_or(json!({})))
    }

    /// Merge keys into `actor.meta` (registry data, not history).
    pub fn patch_actor_meta(&self, id: &str, patch: Value) -> Result<()> {
        self.conn.execute(
            "UPDATE actor SET meta = json_patch(meta, ?2) WHERE id = ?1",
            params![id, patch.to_string()],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ops::{ClaimOpts, NewIssue, WaitOpts};
    use crate::view::With;

    #[test]
    fn difficulty_migration_preserves_unset_legacy_issues() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..15])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let issue = store.read(None, |c| c.issue("trk-old")).unwrap();
        assert_eq!(issue.title, "Existing issue");
        assert_eq!(issue.difficulty, None);
        let view = store
            .read(None, |c| c.show("trk-old", With::default()))
            .unwrap();
        assert_eq!(view.get("difficulty"), Some(&Value::Null));
        for value in ["small", "standard", "hard"] {
            store
                .conn
                .execute("UPDATE issue SET difficulty = ?1", [value])
                .unwrap();
        }
        for value in ["", "Small", " standard", "hard ", "unknown"] {
            assert!(
                store
                    .conn
                    .execute("UPDATE issue SET difficulty = ?1", [value])
                    .is_err()
            );
        }
        store
            .conn
            .execute("UPDATE issue SET difficulty = NULL", [])
            .unwrap();
        assert_eq!(
            store.read(None, |c| c.issue("trk-old")).unwrap().difficulty,
            None
        );
    }

    #[test]
    fn worker_migration_preserves_claims_without_adopting_existing_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..14])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "UPDATE issue SET state = 'claimed' WHERE id = 'trk-old';
             INSERT INTO claim(issue_id, actor, claimed_at)
             VALUES ('trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z');",
        )
        .unwrap();
        drop(conn);
        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        assert!(
            store
                .read(None, |ctx| ctx.worker_attempts("bugs"))
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            store
                .read(None, |ctx| ctx.active_claim("trk-old"))
                .unwrap()
                .unwrap()
                .actor,
            "human:alice@example.com"
        );
        assert_eq!(
            store.read(None, |ctx| ctx.issue("trk-old")).unwrap().state,
            State::Claimed
        );

        let conn = Connection::open_in_memory().unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(include_str!("schema.sql")).unwrap();
        let mut fresh = Store {
            conn,
            opts: store.opts.clone(),
        };
        // Both migrated and direct-schema databases must retain ownership across
        // waits and restore the exact claim that later releases the slot.
        for database in [&mut store, &mut fresh] {
            let owner = "agent:omp:migrated-worker";
            let issue = database
                .write("human:alice@example.com", false, |ctx| {
                    ctx.create(NewIssue {
                        title: "Worker lifecycle".into(),
                        ..Default::default()
                    })
                })
                .unwrap();
            let attempt = database
                .write(owner, false, |ctx| {
                    ctx.reserve_worker("bugs", 1, &issue, ClaimOpts::default())
                })
                .unwrap()
                .unwrap();
            database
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
            let restored = database
                .write(owner, false, |ctx| ctx.resume_chat(&issue, "Continue"))
                .unwrap();
            let owned = database
                .read(None, |ctx| ctx.worker_attempts("bugs"))
                .unwrap();
            assert_eq!(owned[0].id, attempt.id);
            assert_eq!(owned[0].claim, restored.id);
            database
                .write(owner, false, |ctx| ctx.release_claim(&issue, false, None))
                .unwrap();
            assert!(
                database
                    .read(None, |ctx| ctx.worker_attempts("bugs"))
                    .unwrap()
                    .is_empty()
            );
        }
    }

    #[test]
    fn blocker_mode_migration_preserves_data_and_requires_completed_blockers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..13])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "INSERT INTO issue(id, title, created_by, created_at, updated_at)
             VALUES ('trk-blocker', 'Blocker', 'human:alice@example.com',
                     '2026-11-20T10:00:00Z', '2026-11-20T10:00:00Z');
             INSERT INTO dep(src, dst, created_by, created_at)
             VALUES ('trk-blocker', 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z');
             UPDATE issue SET state = 'closed', close_reason = 'abandoned',
                 closed_at = '2026-11-20T10:00:00Z' WHERE id = 'trk-blocker';",
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let issue = store.read(None, |c| c.issue("trk-old")).unwrap();
        assert_eq!(issue.title, "Existing issue");
        assert_eq!(issue.blocker_mode, BlockerMode::All);
        assert_eq!(
            store.read(None, |c| c.events("trk-old")).unwrap()[1].payload["body"],
            "preserved searchable reply"
        );
        assert_eq!(
            store.read(None, |c| c.blocked_by("trk-old")).unwrap(),
            ["trk-blocker"]
        );
        for mode in ["all", "any"] {
            store
                .conn
                .execute(
                    "UPDATE issue SET blocker_mode = ?1 WHERE id = 'trk-old'",
                    [mode],
                )
                .unwrap();
            assert!(
                !store
                    .conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM ready WHERE id = 'trk-old')",
                        [],
                        |r| r.get::<_, bool>(0),
                    )
                    .unwrap()
            );
        }
        store
            .conn
            .execute(
                "UPDATE issue SET close_reason = 'done' WHERE id = 'trk-blocker'",
                [],
            )
            .unwrap();
        assert!(
            store
                .conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM ready WHERE id = 'trk-old')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        );
        assert!(
            store
                .conn
                .execute("UPDATE issue SET blocker_mode = 'invalid'", [])
                .is_err()
        );
    }

    #[test]
    fn supervisor_migration_preserves_enabled_queue_and_initializes_empty_diagnostics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..12])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute("UPDATE queue_setting SET enabled = 1 WHERE id = 1", [])
            .unwrap();
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        assert!(store.read(None, |c| c.queue_setting()).unwrap().enabled);
        assert!(
            store
                .read(None, |c| c.queue_supervisor())
                .unwrap()
                .is_none()
        );
        assert!(store.read(None, |c| c.queue_failure()).unwrap().is_none());
        assert_eq!(
            store.read(None, |c| c.issue("trk-old")).unwrap().title,
            "Existing issue"
        );
    }

    #[test]
    fn queue_settings_migration_preserves_v11_data_and_backs_up_before_defaulting_off() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..11])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "INSERT INTO check_lock (id, pid, host, started_at, pgid)
             VALUES (1, 41, 'old-host', '2026-11-20T10:00:00Z', 51);
             INSERT INTO check_watch
               (pid, host, started_at, heartbeat_at, pause_seconds, next_pass_at)
             VALUES (41, 'old-host', '2026-11-20T10:00:00Z',
                     '2026-11-20T10:01:00Z', 120, '2026-11-20T10:03:00Z');
             INSERT INTO check_run
               (issue_id, result, at, duration_ms, exit, timed_out, output, output_truncated, wake)
             VALUES ('trk-old', 'woken', '2026-11-20T10:00:00Z', 12, 0, 0,
                     'preserved output', 0, '{\"actor\":\"agent:omp:old\"}');",
        )
        .unwrap();
        drop(conn);

        let store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(
            store
                .conn
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            migrations().len() as u32
        );
        assert_eq!(
            store.read(None, |c| c.queue_setting()).unwrap(),
            crate::queue::QueueSetting {
                enabled: false,
                set_by: None,
                set_at: None,
            }
        );
        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        let backup = Store {
            conn: Connection::open(&backups[0]).unwrap(),
            opts: StoreOpts::default(),
        };
        assert_eq!(
            backup
                .conn
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            11
        );
        assert_eq!(
            backup
                .conn
                .query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE name = 'queue_setting'",
                    [],
                    |row| row.get::<_, u32>(0),
                )
                .unwrap(),
            0
        );
        for database in [&store, &backup] {
            assert_eq!(
                database
                    .conn
                    .query_row("SELECT title FROM issue WHERE id = 'trk-old'", [], |row| {
                        row.get::<_, String>(0)
                    })
                    .unwrap(),
                "Existing issue"
            );
            let events = database.read(None, |c| c.all_events()).unwrap();
            assert_eq!(events.len(), 2);
            assert_eq!(events[0].seq, 7);
            assert_eq!(events[1].seq, 41);
            assert_eq!(events[1].payload["body"], "preserved searchable reply");
            assert_eq!(
                database.read(None, |c| c.check_lock()).unwrap(),
                Some((
                    41,
                    Some("old-host".into()),
                    "2026-11-20T10:00:00Z".into(),
                    Some(51),
                ))
            );
            assert_eq!(
                database
                    .conn
                    .query_row(
                        "SELECT pause_seconds, next_pass_at FROM check_watch
                         WHERE pid = 41 AND host = 'old-host'",
                        [],
                        |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
                    )
                    .unwrap(),
                (120, "2026-11-20T10:03:00Z".into())
            );
            assert_eq!(
                database
                    .conn
                    .query_row(
                        "SELECT output, wake FROM check_run WHERE issue_id = 'trk-old'",
                        [],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                    )
                    .unwrap(),
                (
                    "preserved output".into(),
                    "{\"actor\":\"agent:omp:old\"}".into(),
                )
            );
        }
        assert_eq!(
            store.read(None, |c| c.all_events()).unwrap(),
            backup.read(None, |c| c.all_events()).unwrap()
        );
        drop(backup);
        drop(store);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        assert!(!store.read(None, |c| c.queue_setting()).unwrap().enabled);
        assert_eq!(
            std::fs::read_dir(dir.path().join("backups"))
                .unwrap()
                .count(),
            1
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
            store.read(None, |c| c.queue_setting()).unwrap(),
            crate::queue::QueueSetting {
                enabled: false,
                set_by: None,
                set_at: None,
            }
        );
        assert!(
            store
                .read(None, |c| c.queue_supervisor())
                .unwrap()
                .is_none()
        );
        assert!(store.read(None, |c| c.queue_failure()).unwrap().is_none());
        let enabled = store
            .write("human:alice@example.com", false, |c| {
                c.set_queue_enabled(true)
            })
            .unwrap();
        assert!(enabled.enabled);
        assert_eq!(enabled.set_by.as_deref(), Some("human:alice@example.com"));
        assert_eq!(enabled.set_at.as_deref(), Some("2026-11-20T10:00:00Z"));
        let events = store.read(None, |c| c.all_events()).unwrap();
        assert_eq!(events.len(), 1);
        assert_eq!(
            events[0].payload,
            json!({"queue": {"from": false, "to": true}})
        );
    }

    #[test]
    fn worker_settings_migrate_from_version_seventeen_without_changing_queue_intent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..17])
            .to_latest(&mut conn)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO actor (id, kind, first_seen) VALUES ('human:alice', 'human', '2026-01-01T00:00:00Z');
             UPDATE queue_setting SET enabled = 1, set_by = 'human:alice', set_at = '2026-01-01T00:00:00Z' WHERE id = 1;",
        ).unwrap();
        drop(conn);
        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(
            store
                .conn
                .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            migrations().len() as u32
        );
        assert!(
            store
                .read(None, |ctx| ctx.worker_settings())
                .unwrap()
                .is_empty()
        );
        assert!(
            !store
                .read(None, |ctx| ctx.worker_setting("bugs"))
                .unwrap()
                .enabled
        );
        let queue = store.read(None, |ctx| ctx.queue_setting()).unwrap();
        assert!(queue.enabled);
        assert_eq!(queue.set_by.as_deref(), Some("human:alice"));
        assert_eq!(
            store.read(None, |ctx| ctx.queue_watch_options()).unwrap(),
            ("30s".into(), false)
        );
        store
            .write("human:alice", false, |ctx| {
                ctx.set_worker_enabled("bugs", true)
            })
            .unwrap();
        assert!(
            store
                .read(None, |ctx| ctx.worker_setting("bugs"))
                .unwrap()
                .enabled
        );
    }

    #[test]
    fn worker_dispatch_migration_preserves_intent_and_failure_and_read_only_never_upgrades() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..18])
            .to_latest(&mut conn)
            .unwrap();
        let failure = json!({
            "at": "2026-01-01T00:00:00Z", "message": "dispatch failed",
            "exit": 1, "signal": null, "consecutive_failures": 1,
            "next_retry_at": "2026-01-01T00:00:10Z"
        });
        conn.execute_batch(
            "INSERT INTO actor (id, kind, first_seen) VALUES ('human:alice', 'human', '2026-01-01T00:00:00Z');",
        ).unwrap();
        conn.execute(
            "INSERT INTO worker_setting (name, enabled, set_by, set_at, last_failure)
             VALUES ('bugs', 1, 'human:alice', '2026-01-01T00:00:00Z', ?1)",
            [failure.to_string()],
        )
        .unwrap();
        drop(conn);
        assert!(Store::open_read_only(&path, StoreOpts::default()).is_err());
        let conn = Connection::open(&path).unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))
                .unwrap(),
            18
        );
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let setting = store.read(None, |ctx| ctx.worker_setting("bugs")).unwrap();
        assert!(setting.enabled);
        assert_eq!(setting.set_by.as_deref(), Some("human:alice"));
        assert_eq!(setting.set_at.as_deref(), Some("2026-01-01T00:00:00Z"));
        assert_eq!(serde_json::to_value(setting.last_failure).unwrap(), failure);
        assert!(setting.last_dispatch.is_none());
    }

    #[test]
    fn run_migration_preserves_evidence_and_groups_only_proven_managed_lineage() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..19])
            .to_latest(&mut conn)
            .unwrap();
        conn.execute_batch(
            "INSERT INTO harness(name) VALUES ('omp');
             INSERT INTO actor(id, kind, harness, first_seen)
               VALUES ('agent:omp:legacy', 'agent', 'omp', '2026-01-01T00:00:00Z');
             INSERT INTO issue(id, state, title, created_by, created_at, updated_at)
               VALUES ('trk-manual', 'claimed', 'Manual', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:02:00Z'),
                      ('trk-chain', 'waiting', 'Restored', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:03:00Z'),
                      ('trk-reused', 'claimed', 'Reused terminal', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:02:00Z'),
                      ('trk-worker', 'waiting', 'Worker only', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z'),
                      ('trk-gone', 'waiting', 'Exited worker', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z');
             INSERT INTO issue(id, state, title, created_by, created_at, updated_at, closed_at, close_reason)
               VALUES ('trk-replaced', 'closed', 'Old wait then replacement', 'agent:omp:legacy',
                 '2026-01-01T00:00:00Z', '2026-01-01T00:03:00Z', '2026-01-01T00:03:00Z', 'done');
             INSERT INTO claim(id, issue_id, actor, claimed_at, released_at, release_reason, host, launcher, terminal, agent)
               VALUES (1, 'trk-manual', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'waiting', NULL, NULL, NULL, NULL),
                      (2, 'trk-manual', 'agent:omp:legacy', '2026-01-01T00:02:00Z', NULL, NULL, NULL, NULL, NULL, NULL),
                      (10, 'trk-chain', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'waiting', 'original-host', 'tmux', 'original-terminal', 'implementer'),
                      (11, 'trk-chain', 'agent:omp:legacy', '2026-01-01T00:02:00Z', '2026-01-01T00:03:00Z', 'waiting', 'later-host', NULL, 'hc42', 'implementer'),
                      (20, 'trk-reused', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'unclaimed', NULL, NULL, 'same-terminal', NULL),
                      (21, 'trk-reused', 'agent:omp:legacy', '2026-01-01T00:02:00Z', NULL, NULL, NULL, NULL, 'same-terminal', NULL),
                      (30, 'trk-worker', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'waiting', NULL, NULL, NULL, NULL),
                      (40, 'trk-gone', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'waiting', NULL, NULL, NULL, NULL),
                      (50, 'trk-replaced', 'agent:omp:legacy', '2026-01-01T00:00:00Z', '2026-01-01T00:01:00Z', 'waiting', NULL, NULL, 'same-terminal', NULL),
                      (51, 'trk-replaced', 'agent:omp:legacy', '2026-01-01T00:02:00Z', '2026-01-01T00:03:00Z', 'closed', NULL, NULL, 'same-terminal', NULL);
             INSERT INTO event(issue_id, actor, at, op, payload)
               VALUES ('trk-manual', 'agent:omp:legacy', '2026-01-01T00:02:00Z', 'claim', '{\"claim\":2,\"resumed_from\":1}'),
                      ('trk-chain', 'agent:omp:legacy', '2026-01-01T00:02:00Z', 'claim', '{\"claim\":11,\"resumed_from\":10}'),
                      ('trk-replaced', 'agent:omp:legacy', '2026-01-01T00:02:00Z', 'claim', '{\"claim\":51}'),
                      ('trk-replaced', 'agent:omp:legacy', '2026-01-01T00:03:00Z', 'close', '{\"reason\":\"done\"}');
             INSERT INTO worker_attempt(id, worker, issue, actor, claim, phase, pid, created_at)
               VALUES ('30', 'bugs', 'trk-worker', 'agent:omp:legacy', 30, 'started', 1, '2026-01-01T00:00:00Z'),
                      ('40', 'bugs', 'trk-gone', 'agent:omp:legacy', 40, 'ended', 1, '2026-01-01T00:00:00Z');",
        ).unwrap();
        let evidence = |conn: &Connection| {
            conn.prepare(
                "SELECT json_object('id', id, 'issue', issue_id, 'actor', actor,
                  'host', host, 'launcher', launcher, 'terminal', terminal, 'agent', agent,
                  'released_at', released_at, 'release_reason', release_reason) FROM claim ORDER BY id",
            ).unwrap().query_map([], |r| r.get::<_, String>(0)).unwrap()
                .collect::<std::result::Result<Vec<_>, _>>().unwrap()
        };
        let before = evidence(&conn);
        let old = Store {
            conn,
            opts: StoreOpts::default(),
        };
        let events = old.read(None, |c| c.all_events()).unwrap();
        drop(old);
        assert!(Store::open_read_only(&path, StoreOpts::default()).is_err());
        let conn = Connection::open(&path).unwrap();
        assert_eq!(
            conn.pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            19
        );
        assert_eq!(evidence(&conn), before);
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(evidence(store.conn()), before);
        assert_eq!(store.read(None, |c| c.all_events()).unwrap(), events);
        store.read(None, |c| {
            assert!(c.run_history("trk-manual")?.is_empty());
            assert!(c.claims("trk-manual")?.iter().all(|claim| claim.run_id.is_none() && claim.authority_generation.is_none()));
            let chain = c.run_history("trk-chain")?;
            assert_eq!(chain.len(), 1);
            uuid::Uuid::parse_str(&chain[0].id).unwrap();
            assert_eq!(chain[0].authority_generation, 2);
            assert_eq!(chain[0].phase, "waiting");
            assert_eq!(chain[0].host.as_deref(), Some("original-host"));
            assert_eq!(chain[0].launcher.as_deref(), Some("tmux"));
            assert_eq!(chain[0].terminal.as_deref(), Some("hc42"));
            let claims = c.claims("trk-chain")?;
            assert!(claims.iter().all(|claim| claim.run_id.as_deref() == Some(chain[0].id.as_str())));
            assert_eq!(claims[0].authority_generation, Some(1));
            assert_eq!(claims[1].authority_generation, Some(2));
            let reused = c.run_history("trk-reused")?;
            assert_eq!(reused.len(), 2);
            assert_ne!(reused[0].id, reused[1].id);
            assert_eq!(reused[0].outcome.as_deref(), Some("released"));
            assert_eq!(reused[1].phase, "started");
            assert!(reused.iter().all(|run| run.launcher.is_none()));
            assert!(reused.iter().all(|run| run.host.is_none()));
            let replaced = c.run_history("trk-replaced")?;
            assert_eq!(replaced.len(), 2);
            assert_eq!(replaced[0].outcome.as_deref(), Some("legacy_unknown"));
            assert_eq!(replaced[0].ended_at.as_deref(), Some("2026-01-01T00:01:00Z"));
            assert_eq!(replaced[1].outcome.as_deref(), Some("done"));
            let worker = c.run_history("trk-worker")?.remove(0);
            assert_eq!(worker.worker.as_deref(), Some("bugs"));
            assert_eq!(worker.phase, "waiting");
            assert_eq!(c.worker_attempts("bugs")?[0].run_id, worker.id);
            let gone = c.run_history("trk-gone")?.remove(0);
            assert_eq!(gone.phase, "ended");
            assert_eq!(gone.outcome.as_deref(), Some("session_ended"));
            assert!(gone.ended_at.is_some());
            Ok(())
        }).unwrap();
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
        assert!(
            store
                .read(None, |ctx| ctx.worker_settings())
                .unwrap()
                .is_empty()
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
            store.read(None, |ctx| ctx.queue_watch_options()).unwrap(),
            ("5s".into(), true)
        );
    }

    #[test]
    fn watch_migration_preserves_queue_owner_and_supports_multiple_watchers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..7])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute(
            "INSERT INTO check_lock (id, pid, host, started_at, pgid)
             VALUES (1, 41, 'old-host', '2026-11-20T10:00:00Z', 51)",
            [],
        )
        .unwrap();
        drop(conn);
        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(
            store.read(None, |c| c.check_lock()).unwrap(),
            Some((
                41,
                Some("old-host".into()),
                "2026-11-20T10:00:00Z".into(),
                Some(51)
            ))
        );
        assert_eq!(
            store.read(None, |c| c.issue("trk-old")).unwrap().title,
            "Existing issue"
        );
        store
            .write("human:alice@example.com", false, |c| {
                c.check_watch_register(41, Some("old-host"))?;
                c.check_watch_register(42, None)
            })
            .unwrap();
        assert_eq!(
            store
                .conn
                .query_row("SELECT count(*) FROM check_watch", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
        );
        drop(store);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(
            store
                .conn
                .query_row("SELECT count(*) FROM check_watch", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            2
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

    #[test]
    fn on_pass_migration_preserves_legacy_waits_and_defaults_to_close() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..6])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute(
            "UPDATE issue SET state = 'waiting', waiting_reason = 'land the branch',
             waiting_check = 'true', check_interval = 300 WHERE id = 'trk-old'",
            [],
        )
        .unwrap();
        drop(conn);
        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        let issue = store.read(None, |c| c.issue("trk-old")).unwrap();
        assert_eq!(issue.waiting_on_pass, OnPass::Close);
        assert_eq!(issue.waiting_reason.as_deref(), Some("land the branch"));
        assert_eq!(
            store
                .read(None, |c| c.show("trk-old", With::default()))
                .unwrap()["waiting"]["on_pass"],
            "close",
        );
        assert_eq!(
            store
                .write("human:alice@example.com", false, |c| c.check_record(
                    "trk-old",
                    "true",
                    c.issue_revision("trk-old")?,
                    &crate::ops::CheckRun {
                        exit: Some(0),
                        ..Default::default()
                    },
                    None,
                ))
                .unwrap(),
            crate::ops::CheckResult::Passed,
        );
    }

    #[test]
    fn check_runs_migration_preserves_issues_and_starts_an_empty_journal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..8])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        let now = jiff::Timestamp::now().to_string();
        conn.execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at)
             VALUES (41, 'watch.remote.invalid', ?1, ?1)",
            [&now],
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let dashboard = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        assert_eq!(dashboard.issues[0].id, "trk-old");
        assert!(dashboard.check_runs.is_empty());
        assert_eq!(dashboard.check_runner.unwrap().pid, 41);
    }

    #[test]
    fn wake_migration_preserves_existing_check_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..9])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute(
            "INSERT INTO check_run (issue_id, result, at, duration_ms, exit, timed_out, output, output_truncated)
             VALUES ('trk-old', 'failed', '2026-11-20T10:00:00Z', 12, 1, 0, 'preserved output', 0)",
            [],
        ).unwrap();
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let dashboard = store
            .read(None, |c| c.dashboard(0, &|_, _, _| None))
            .unwrap();
        assert_eq!(dashboard.check_runs.len(), 1);
        assert_eq!(dashboard.check_runs[0].result, "failed");
        assert_eq!(dashboard.check_runs[0].output, "preserved output");
        assert!(dashboard.check_runs[0].wake.is_none());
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
    fn chat_event_migration_preserves_history_search_and_append_only_guards() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let old = migrations();
        Migrations::from_slice(&old[..1])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        let store = Store {
            conn,
            opts: StoreOpts::default(),
        };
        let human = "human:alice@example.com";
        let id = "trk-old".to_string();
        let before = store.read(None, |c| c.events(&id)).unwrap();
        drop(store);
        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        let backups: Vec<_> = std::fs::read_dir(dir.path().join("backups"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(backups.len(), 1);
        let backup = Store {
            conn: Connection::open(&backups[0]).unwrap(),
            opts: StoreOpts::default(),
        };
        assert_eq!(
            backup
                .conn
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            1
        );
        assert_eq!(backup.read(None, |c| c.events(&id)).unwrap(), before);
        assert_eq!(
            store
                .conn
                .pragma_query_value(None, "user_version", |r| r.get::<_, u32>(0))
                .unwrap(),
            migrations().len() as u32
        );
        assert_eq!(store.read(None, |c| c.events(&id)).unwrap(), before);
        assert_eq!(
            store.read(None, |c| c.notes(&id)).unwrap()[0]["body"],
            "preserved searchable reply"
        );
        store
            .write(human, false, |c| {
                c.note(&id, "new searchable reply", None)?;
                Ok(())
            })
            .unwrap();
        let matches: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM search WHERE search MATCH 'searchable'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(matches, 2);
        assert!(
            store
                .conn
                .execute("UPDATE event SET op = 'note'", [])
                .is_err()
        );
        assert!(store.conn.execute("DELETE FROM event", []).is_err());
    }

    #[test]
    fn inbox_removal_preserves_legacy_notes_without_delivery_markers() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let old = migrations();
        Migrations::from_slice(&old[..5])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "INSERT INTO event(seq, issue_id, actor, at, op, payload)
             VALUES (42, 'trk-old', 'human:alice@example.com', '2026-11-20T10:00:00Z',
                     'note', '{\"body\":\"legacy directed note\",\"to_agent\":true,\"amends\":41}');
             INSERT INTO inbox(note_seq, issue_id) VALUES (41, 'trk-old');
             INSERT INTO inbox(note_seq, issue_id, delivered_at, delivered_to)
             VALUES (42, 'trk-old', '2026-11-20T10:01:00Z', 'human:alice@example.com');",
        )
        .unwrap();
        let before = {
            let store = Store {
                conn,
                opts: StoreOpts::default(),
            };
            store.read(None, |c| c.events("trk-old")).unwrap()
        };

        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        assert_eq!(store.read(None, |c| c.events("trk-old")).unwrap(), before);
        let removed_objects: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM sqlite_schema WHERE name IN ('inbox', 'inbox_pending')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(removed_objects, 0);
        let notes = store.read(None, |c| c.notes("trk-old")).unwrap();
        assert_eq!(notes.len(), 2);
        assert_eq!(notes[0]["body"], "preserved searchable reply");
        assert_eq!(notes[1]["body"], "legacy directed note");
        assert_eq!(notes[1]["amends"], 41);
        assert!(notes.iter().all(|note| note.get("to_agent").is_none()));
        assert_eq!(
            store
                .read(None, |c| c.list("text~directed", None, None))
                .unwrap()
                .len(),
            1
        );
        let seq = store
            .write("human:alice@example.com", false, |c| {
                c.note("trk-old", "new ordinary note", Some(42))
            })
            .unwrap();
        let events = store.read(None, |c| c.events("trk-old")).unwrap();
        assert_eq!(&events[..before.len()], before.as_slice());
        let new_note = events.last().unwrap();
        assert_eq!(new_note.seq, seq);
        assert_eq!(
            new_note.payload,
            json!({"body": "new ordinary note", "amends": 42})
        );
        assert!(
            store
                .conn
                .execute("UPDATE event SET payload = '{}'", [])
                .is_err()
        );
        assert!(store.conn.execute("DELETE FROM event", []).is_err());
    }

    #[test]
    fn gc_migration_keeps_existing_closed_issues_pending() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let old = migrations();
        Migrations::from_slice(&old[..3])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute(
            "UPDATE issue SET state = 'closed', close_reason = 'done',
             closed_at = '2026-11-20T10:00:00Z' WHERE id = 'trk-old'",
            [],
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let pending: i64 = store
            .conn
            .query_row(
                "SELECT count(*) FROM issue
             WHERE state = 'closed' AND gc_collected_at IS NULL",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(pending, 1);
        let reservations: i64 = store
            .conn
            .query_row("SELECT count(*) FROM gc_reservation", [], |r| r.get(0))
            .unwrap();
        assert_eq!(reservations, 0);
        assert_eq!(store.read(None, |c| c.events("trk-old")).unwrap().len(), 2);
    }

    #[test]
    fn gc_sessions_migration_requeues_previously_collected_agent_issues_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let old = migrations();
        Migrations::from_slice(&old[..4])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute_batch(
            "INSERT INTO harness(name) VALUES ('omp');
             INSERT INTO actor(id, kind, harness, first_seen)
             VALUES ('agent:omp:legacy', 'agent', 'omp', '2026-11-20T10:00:00Z');
             INSERT INTO claim(issue_id, actor, claimed_at, released_at, release_reason)
             VALUES ('trk-old', 'agent:omp:legacy', '2026-11-20T10:00:00Z',
                     '2026-11-20T10:00:00Z', 'closed');
             UPDATE issue SET state = 'closed', close_reason = 'done',
                    closed_at = '2026-11-20T10:00:00Z',
                    gc_collected_at = '2026-11-20T10:00:00Z' WHERE id = 'trk-old';",
        )
        .unwrap();
        drop(conn);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let completed = || {
            store
                .conn
                .query_row(
                    "SELECT gc_collected_at FROM issue WHERE id = 'trk-old'",
                    [],
                    |r| r.get::<_, Option<String>>(0),
                )
                .unwrap()
        };
        assert_eq!(completed(), None);
        store
            .conn
            .execute(
                "UPDATE issue SET gc_collected_at = '2026-11-20T11:00:00Z' WHERE id = 'trk-old'",
                [],
            )
            .unwrap();
        drop(store);
        let store = Store::open(&path, StoreOpts::default()).unwrap();
        let collected: Option<String> = store
            .conn
            .query_row(
                "SELECT gc_collected_at FROM issue WHERE id = 'trk-old'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(collected.as_deref(), Some("2026-11-20T11:00:00Z"));
    }

    #[test]
    fn epic_migration_preserves_existing_data_and_extends_history() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let old = migrations();
        Migrations::from_slice(&old[..2])
            .to_latest(&mut conn)
            .unwrap();
        seed_legacy_database(&conn);
        conn.execute(
            "INSERT INTO event(seq, issue_id, actor, at, op)
             VALUES (99, 'trk-old', 'human:alice@example.com',
                     '2026-11-20T10:00:00Z', 'resume_chat')",
            [],
        )
        .unwrap();
        let before = {
            let store = Store {
                conn,
                opts: StoreOpts::default(),
            };
            store.read(None, |c| c.events("trk-old")).unwrap()
        };

        let mut store = Store::open(&path, StoreOpts::default()).unwrap();
        let human = "human:alice@example.com";
        assert_eq!(store.read(None, |c| c.events("trk-old")).unwrap(), before);
        assert_eq!(store.read(None, |c| c.all_events()).unwrap(), before);
        assert_eq!(store.read(None, |c| c.issue("trk-old")).unwrap().epic, None);
        assert_eq!(
            store.read(None, |c| c.notes("trk-old")).unwrap()[0]["body"],
            "preserved searchable reply"
        );
        store
            .write(human, false, |c| {
                c.note("trk-old", "new searchable reply", None)?;
                Ok(())
            })
            .unwrap();
        assert_eq!(
            store
                .conn
                .query_row(
                    "SELECT count(*) FROM search WHERE search MATCH 'searchable'",
                    [],
                    |r| r.get::<_, i64>(0),
                )
                .unwrap(),
            2
        );
        assert_eq!(
            store
                .conn
                .query_row(
                    "SELECT count(*) FROM search WHERE source = 'issue'",
                    [],
                    |r| { r.get::<_, i64>(0) }
                )
                .unwrap(),
            1
        );
        store
            .conn
            .execute_batch(
                "INSERT INTO epic(name, created_by, created_at)
                 VALUES ('curated', 'human:alice@example.com', '2026-11-20T10:00:00Z');
                 UPDATE issue SET epic = 'curated' WHERE id = 'trk-old';
                 UPDATE epic SET name = 'renamed' WHERE name = 'curated';",
            )
            .unwrap();
        assert_eq!(
            store
                .read(None, |c| c.issue("trk-old"))
                .unwrap()
                .epic
                .as_deref(),
            Some("renamed")
        );
        assert_eq!(
            store
                .conn
                .query_row("SELECT description FROM epic", [], |r| r
                    .get::<_, String>(0))
                .unwrap(),
            ""
        );
        let events = store
            .write(human, false, |c| {
                ["epic_create", "epic_rename", "epic_archive"]
                    .into_iter()
                    .map(|op| c.event(None, op, json!({"name": "renamed"})))
                    .collect::<Result<Vec<_>>>()
            })
            .unwrap();
        assert_eq!(events, [101, 102, 103]);
        let history = store.read(None, |c| c.all_events()).unwrap();
        assert_eq!(&history[..before.len()], before.as_slice());
        assert!(
            history[history.len() - 3..]
                .iter()
                .all(|event| event.issue_id.is_none())
        );
        assert!(
            store
                .conn
                .execute("UPDATE event SET op = 'note'", [])
                .is_err()
        );
        assert!(store.conn.execute("DELETE FROM event", []).is_err());
        assert!(store.conn.execute("DELETE FROM issue", []).is_err());
        assert!(
            store
                .conn
                .execute("UPDATE issue SET epic = 'missing'", [])
                .is_err()
        );
        assert!(
            store
                .conn
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .query([])
                .unwrap()
                .next()
                .unwrap()
                .is_none()
        );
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
            prefix: "orch".into(),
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
        let supported = migrations().len() as u32;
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

    #[test]
    fn recovery_migration_preserves_runs_without_inventing_session_evidence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trk.db");
        let mut conn = Connection::open(&path).unwrap();
        let steps = migrations();
        Migrations::from_slice(&steps[..22])
            .to_latest(&mut conn)
            .unwrap();
        let actor = "agent:omp:before-recovery";
        conn.execute_batch(
            "INSERT INTO harness (name) VALUES ('omp');
             INSERT INTO actor (id, kind, harness, first_seen)
               VALUES ('agent:omp:before-recovery', 'agent', 'omp', '2026-12-01T00:00:00Z');
             INSERT INTO issue (id, title, state, created_by, created_at, updated_at)
               VALUES ('trk-old', 'Preexisting session', 'claimed', 'agent:omp:before-recovery',
                 '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z');
             INSERT INTO claim (id, issue_id, actor, claimed_at, lease_until)
               VALUES (1, 'trk-old', 'agent:omp:before-recovery', '2026-12-01T00:00:00Z',
                 '2026-12-01T00:30:00Z');
             INSERT INTO run (id, issue_id, actor, authority_generation, current_claim, phase, created_at)
               VALUES ('old-run', 'trk-old', 'agent:omp:before-recovery', 1, 1, 'started',
                 '2026-12-01T00:00:00Z');
             UPDATE claim SET run_id = 'old-run', authority_generation = 1 WHERE id = 1;",
        ).unwrap();
        let store = Store {
            conn,
            opts: StoreOpts {
                now: Some("2026-12-01T00:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        };
        let run = store.read(None, |c| c.run_record("old-run")).unwrap();
        let claims = store.read(None, |c| c.claims("trk-old")).unwrap();
        let events = store.read(None, |c| c.all_events()).unwrap();
        let opts = store.opts.clone();
        drop(store);
        let mut store = Store::open(&path, opts).unwrap();
        assert_eq!(store.read(None, |c| c.run_record(&run.id)).unwrap(), run);
        assert_eq!(store.read(None, |c| c.claims("trk-old")).unwrap(), claims);
        assert_eq!(store.read(None, |c| c.all_events()).unwrap(), events);
        assert!(
            !store
                .write(actor, false, |c| c.bind_run_session(&run.id))
                .unwrap()
        );
        store.opts.now = Some("2026-12-02T00:00:00Z".parse().unwrap());
        store.opts.run_authority = Some(crate::run::RunAuthority {
            run_id: run.id,
            generation: None,
        });
        assert!(
            store
                .write(actor, false, |c| c
                    .recover_claim("trk-old", &Default::default(),))
                .is_err()
        );
    }
}
