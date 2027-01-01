//! Issue operations. Each runs inside a write [`Ctx`]. State changes happen
//! only here:
//!
//! ```text
//! open    → claimed            claim
//! claimed → open               release, reap, lease expiry
//! claimed → closed | waiting   close, wait
//! waiting → closed | claimed | open  condition passes | wakes session | reopens
//! open    → closed             close
//! closed  → open               reopen
//! ```

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use rand::RngExt;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value, json};

use crate::config_v2::settings::IssuePrefix;
use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{
    ActorId, BlockerMode, CLOSE_REASONS, Claim, DEFAULT_PRIORITY, Issue, LINK_LABEL_MAX, Link,
    OnPass, PRIORITIES, State, fmt_ts,
};
use crate::store::{Ctx, ISSUE_COLS, row_to_issue};

pub(crate) const ID_ALPHABET: &str = "0123456789abcdefghjkmnpqrstvwxyz";
pub(crate) const MIN_ID_LEN: usize = 5;
const ID_ATTEMPTS_PER_LENGTH: usize = 8;

pub(crate) fn is_canonical_issue_id(id: &str) -> bool {
    let suffix = match id.split_once('-') {
        Some((prefix, suffix)) if IssuePrefix::is_valid(prefix) => suffix,
        Some(_) => return false,
        None => id,
    };
    is_random_issue_id(suffix)
}

pub(crate) fn is_random_issue_id(id: &str) -> bool {
    id.len() >= MIN_ID_LEN && id.bytes().all(|c| ID_ALPHABET.as_bytes().contains(&c))
}

fn checkout_issue_prefix(root: &str) -> String {
    let name = Path::new(root)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let mut initials = String::with_capacity(IssuePrefix::MAX_LEN);
    let mut first_word = "";
    for part in name.split(|c: char| !c.is_ascii_alphanumeric()) {
        let bytes = part.as_bytes();
        if bytes.is_empty() {
            continue;
        }
        let breaks = (1..bytes.len()).filter(|&i| {
            bytes[i].is_ascii_uppercase()
                && (!bytes[i - 1].is_ascii_uppercase()
                    || bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
        });
        let mut starts = std::iter::once(0).chain(breaks).peekable();
        while let Some(i) = starts.next() {
            if initials.is_empty() {
                first_word = &part[..starts.peek().copied().unwrap_or(part.len())];
            }
            initials.push(char::from(bytes[i].to_ascii_lowercase()));
            if initials.len() == IssuePrefix::MAX_LEN {
                return initials;
            }
        }
    }
    match initials.len() {
        0 => initials.push_str("repo"),
        1 => {
            initials.clear();
            initials.extend(
                first_word
                    .bytes()
                    .take(IssuePrefix::MAX_LEN)
                    .map(|b| char::from(b.to_ascii_lowercase())),
            );
        }
        _ => {}
    }
    initials
}

/// How much of a failed condition's output is kept in the note.
pub const CHECK_OUTPUT_TAIL: usize = 4096;

/// Physical-time heartbeat cadence and expiry for `trk queue --watch`.
pub const CHECK_WATCH_HEARTBEAT_SECS: u64 = 5;
pub const CHECK_WATCH_EXPIRY_SECS: i64 = 30;

pub(crate) struct CheckWatch {
    pub pid: i64,
    pub host: String,
    pub started_at: String,
    pub heartbeat_at: String,
    pub pause_seconds: Option<i64>,
    pub last_pass_started_at: Option<String>,
    pub last_pass_finished_at: Option<String>,
    pub next_pass_at: Option<String>,
}

impl CheckWatch {
    fn from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            pid: r.get(0)?,
            host: r.get(1)?,
            started_at: r.get(2)?,
            heartbeat_at: r.get(3)?,
            pause_seconds: r.get(4)?,
            last_pass_started_at: r.get(5)?,
            last_pass_finished_at: r.get(6)?,
            next_pass_at: r.get(7)?,
        })
    }

    fn fresh(&self, now: jiff::Timestamp) -> bool {
        self.heartbeat_at
            .parse::<jiff::Timestamp>()
            .is_ok_and(|heartbeat| {
                heartbeat >= now - jiff::SignedDuration::from_secs(CHECK_WATCH_EXPIRY_SECS)
            })
    }

    fn local(&self) -> bool {
        !self.host.is_empty() && crate::system::hostname() == Some(self.host.as_str())
    }

    fn live(&self, now: jiff::Timestamp) -> bool {
        self.fresh(now)
            && (!self.local() || crate::system::process_started_before(self.pid, &self.started_at))
    }
}

#[derive(Debug, Clone, Default)]
pub struct NewIssue {
    /// An explicit canonical ID; otherwise one is allocated.
    pub id: Option<String>,
    /// Explicit, already resolved checkout. Omission never infers a repository.
    pub repository: Option<crate::repository::Checkout>,
    pub title: String,
    pub description: String,
    /// Named text inputs; a sequence retains duplicate names for validation.
    pub answers: Option<Vec<(String, String)>>,
    pub priority: Option<String>,
    pub difficulty: Option<String>,
    pub issue_type: Option<String>,
    pub tags: BTreeSet<String>,
    pub epic: Option<String>,
    pub blocker_mode: BlockerMode,
    /// Issues that block the new one.
    pub blocked_by: Vec<String>,
    /// Issues the new one blocks.
    pub blocks: Vec<String>,
    /// The issue this one was discovered from.
    pub followup_of: Option<String>,
}

/// Changes to the authored fields; `None` leaves a field alone.
#[derive(Debug, Clone, Default)]
pub struct Edit {
    /// Omit to preserve; Some(None) explicitly detaches.
    pub repository: Option<Option<crate::repository::Checkout>>,
    pub title: Option<String>,
    pub description: Option<String>,
    /// Replaces the complete answer set, or explicitly converts legacy content.
    pub answers: Option<Vec<(String, String)>>,
    pub priority: Option<String>,
    pub difficulty: Option<Option<String>>,
    pub issue_type: Option<String>,
    /// Complete membership replacement; unchanged orphan tags are retained.
    pub tags: Option<BTreeSet<String>>,
    pub add_tags: BTreeSet<String>,
    pub remove_tags: BTreeSet<String>,
    pub clear_tags: bool,
    pub epic: Option<Option<String>>,
    pub blocker_mode: Option<BlockerMode>,
}

#[derive(Debug, Clone, Default)]
pub struct ClaimOpts {
    pub lease: Option<jiff::SignedDuration>,
    pub worktree: Option<String>,
    pub host: Option<String>,
    pub agent: Option<String>,
    pub terminal: Option<String>,
    pub launcher: Option<String>,
    pub force: bool,
    pub on_behalf_of: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct WaitOpts {
    pub reason: Option<String>,
    pub force: bool,
}

/// Execution diagnostics retained by the waiting queue.
#[derive(Debug, Clone, Default)]
pub struct CheckRun {
    /// `None` when the command was killed or could not start.
    pub exit: Option<i32>,
    pub timed_out: bool,
    /// Combined stdout and stderr.
    pub output: String,
}

/// The waiting queue runner's pid, host, start time and active subprocess group.
pub type CheckLock = (i64, Option<String>, String, Option<i64>);

/// What applying an exact named-gate result did to the issue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckResult {
    /// The completion gate was satisfied: closed as done.
    Passed,
    /// The gate is pending: scheduled another observation.
    Retry,
    /// Observation is durable; the original worker has no execution capacity.
    Deferred,
    /// The gate needs attention: reopened with its durable evidence.
    Failed,
    /// A gate needing attention restored the waiting session for repair.
    Woken {
        claim: i64,
    },
    /// A satisfied gate restored the waiting session for follow-up work.
    PassWoken {
        claim: i64,
    },
    /// A fresh run started instead of restoring the original.
    Replaced,
    PassReplaced,
    /// Admission consumed the result, but launch did not confirm a start.
    ReplacementFailed,
    /// A satisfied wake gate reopened because its session was unavailable.
    PassReopened,
    /// The accepted wait or latest result changed; nothing was restored.
    Skipped,
}

/// Admission fence for an exact queue wake. The caller holds the queue lock and
/// has confirmed locally that the tracked original is gone.
#[derive(Clone, Copy)]
pub struct GateReplacement<'a> {
    pub execution: &'a crate::execution::Execution,
    pub previous: &'a Claim,
    pub wait_id: &'a str,
    pub revision: i64,
    pub result_id: &'a str,
}

impl CheckResult {
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            CheckResult::Passed => "passed",
            CheckResult::Retry => "retry",
            CheckResult::Deferred => "deferred",
            CheckResult::Failed => "failed",
            CheckResult::Woken { .. } => "woken",
            CheckResult::PassWoken { .. } => "pass_woken",
            CheckResult::Replaced => "replaced",
            CheckResult::PassReplaced => "pass_replaced",
            CheckResult::ReplacementFailed => "replacement_failed",
            CheckResult::PassReopened => "pass_reopened",
            CheckResult::Skipped => "skipped",
        }
    }
}

fn check_priority(p: &str) -> Result<String> {
    let up = p.trim().to_ascii_uppercase();
    if PRIORITIES.contains(&up.as_str()) {
        Ok(up)
    } else {
        Err(
            Error::new(Code::InvalidField, format!("invalid priority '{p}'"))
                .with_detail("allowed", json!(PRIORITIES)),
        )
    }
}

fn check_difficulty(difficulty: &str) -> Result<()> {
    const ALLOWED: [&str; 3] = ["small", "standard", "hard"];
    if ALLOWED.contains(&difficulty) {
        Ok(())
    } else {
        Err(Error::new(
            Code::InvalidField,
            format!("invalid difficulty '{difficulty}'"),
        )
        .with_detail("allowed", json!(ALLOWED)))
    }
}

fn check_type<'a>(issue_type: &'a str, allowed: &[String]) -> Result<&'a str> {
    let issue_type = issue_type.trim();
    if !issue_type.is_empty() && allowed.iter().any(|name| name == issue_type) {
        Ok(issue_type)
    } else {
        Err(
            Error::new(Code::InvalidField, format!("unknown type '{issue_type}'"))
                .with_detail("allowed", json!(allowed))
                .with_hint("choose an active type; check `trk fields --type TYPE` with the same --repo selector as creation, or update the schema-2 catalog"),
        )
    }
}

pub(crate) fn tail(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut start = s.len() - max;
    while !s.is_char_boundary(start) {
        start += 1;
    }
    &s[start..]
}

impl crate::StoreOpts {
    /// The default is projected from the effective catalog for this context.
    /// Check the actual association, never the caller's working directory.
    ///
    /// # Errors
    /// Rejects a missing or unknown type or an incompatible repository selection.
    pub fn filing_type<'a>(
        &'a self,
        name: Option<&'a str>,
        has_repository: bool,
    ) -> Result<&'a str> {
        let name = name.unwrap_or(&self.default_type).trim();
        let Some(types) = &self.type_fields else {
            return check_type(name, &self.known_types);
        };
        if name.is_empty() {
            return Err(
                Error::new(Code::InvalidField, "no default type for this context").with_hint(
                    "specify --type TYPE; for repository work use --repo . or --repo PATH",
                ),
            );
        }
        let fields = types.get(name).ok_or_else(|| {
            Error::new(
                Code::InvalidField,
                format!("unknown active issue type '{name}'"),
            )
            .with_detail("allowed", json!(types.keys().collect::<Vec<_>>()))
            .with_hint("select an active type from the resolved catalog")
        })?;
        if let Some(reason) = fields.repository.rejection(has_repository) {
            return Err(
                Error::new(Code::InvalidField, format!("type '{name}' {reason}")).with_hint(
                    if has_repository {
                        "omit --repo on create or use --clear-repo on edit"
                    } else {
                        "select the intended checkout with --repo . or --repo PATH"
                    },
                ),
            );
        }
        Ok(name)
    }
}

impl Ctx<'_> {
    /// Retain the final runner outcome, including retries and stale executions.
    /// Keep this separate from lifecycle events so polling does not flood history.
    ///
    /// # Errors
    /// Returns a storage or serialization error if the result or wake evidence cannot be recorded.
    pub fn check_run_record(
        &self,
        id: &str,
        result: CheckResult,
        run: &CheckRun,
        duration_ms: u64,
        wake: Option<&crate::wake::WakeDisposition>,
    ) -> Result<()> {
        // Deferred observations are already in gate_result and the request
        // journal. Record the check once, on disposition, not once per drain.
        if result == CheckResult::Deferred {
            return Ok(());
        }
        let result = match result {
            CheckResult::Passed | CheckResult::PassReopened => "passed",
            CheckResult::Woken { .. }
            | CheckResult::PassWoken { .. }
            | CheckResult::Replaced
            | CheckResult::PassReplaced => "woken",
            CheckResult::ReplacementFailed => "failed",
            other => other.as_str(),
        };
        let output = tail(&run.output, CHECK_OUTPUT_TAIL);
        let truncated =
            output.len() < run.output.len() || run.output.starts_with("[trk] output truncated;");
        self.conn.execute(
            "INSERT INTO check_run
             (issue_id, result, at, duration_ms, exit, timed_out, output, output_truncated, wake)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id,
                result,
                self.ts(),
                i64::try_from(duration_ms).unwrap_or(i64::MAX),
                run.exit,
                run.timed_out,
                output,
                truncated,
                wake.map(serde_json::to_string).transpose()?
            ],
        )?;
        if let Some(wake) = wake.filter(|w| {
            !matches!(
                w.status,
                crate::wake::WakeStatus::NotRequested | crate::wake::WakeStatus::Stale
            )
        }) {
            let body = match &wake.next_action {
                Some(action) => format!("{}\nNext action: {action}", wake.detail),
                None => wake.detail.clone(),
            };
            self.event(
                Some(id),
                "note",
                json!({
                    "body": body,
                    "wake": wake,
                    "revision": self.issue_revision(id)?,
                }),
            )?;
        }
        self.conn.execute(
            "DELETE FROM check_run WHERE seq NOT IN
             (SELECT seq FROM check_run ORDER BY seq DESC LIMIT 100)",
            [],
        )?;
        Ok(())
    }

    fn save_issue(&self, i: &Issue) -> Result<()> {
        self.conn.execute(
            "UPDATE issue SET state = ?2, title = ?3, description = ?4, priority = ?5, type = ?6,
                    close_reason = ?7, waiting_reason = ?8, check_interval = ?9,
                    next_check_at = ?10, last_check_at = ?11, wait_cwd = ?12,
                    closed_at = ?13, updated_at = ?14, wake_count = ?15, epic = ?16,
                    waiting_on_pass = ?17, blocker_mode = ?18, difficulty = ?19
             WHERE id = ?1",
            params![
                i.id,
                i.state.as_str(),
                i.title,
                i.description,
                i.priority,
                i.issue_type,
                i.close_reason,
                i.waiting_reason,
                i.check_interval,
                i.next_check_at,
                i.last_check_at,
                i.wait_cwd,
                i.closed_at,
                self.ts(),
                i.wake_count,
                i.epic,
                i.waiting_on_pass.as_str(),
                i.blocker_mode.as_str(),
                i.difficulty,
            ],
        )?;
        Ok(())
    }

    fn clear_waiting(issue: &mut Issue) {
        issue.waiting_reason = None;
        issue.waiting_on_pass = OnPass::Close;
        issue.check_interval = None;
        issue.next_check_at = None;
        issue.last_check_at = None;
        issue.wait_cwd = None;
    }

    fn invalid_state(issue: &Issue, what: &str) -> Error {
        Error::new(
            Code::InvalidState,
            format!("{} is {}; {what}", issue.id, issue.state),
        )
        .with_issue(&issue.id)
        .with_detail("state", issue.state.as_str())
    }

    /// Only the claimant may act on a claimed issue; a human may force it.
    fn claimant_check(
        &self,
        issue: &Issue,
        claim: Option<&Claim>,
        force: bool,
        what: &str,
    ) -> Result<bool> {
        if let Some(c) = claim
            && c.actor != self.actor_str()?
        {
            if force && !self.actor()?.is_agent() {
                return Ok(true);
            }
            let error = Error::new(
                Code::NotClaimant,
                format!(
                    "{} is claimed by {}; only the claimant may {what} it",
                    issue.id, c.actor
                ),
            )
            .with_issue(&issue.id)
            .with_detail("claimant", c.actor.clone());
            return Err(if what == "release" && !self.actor()?.is_agent() {
                error.with_hint(format!(
                    "run `trk release {} --force` to override (recorded)",
                    issue.id
                ))
            } else {
                error.with_hint("pass --force to override (recorded)")
            });
        }
        Ok(false)
    }

    /// Lifecycle writes require the acting agent's active claim.
    fn agent_gate(&self, issue_id: &str, claim: Option<&Claim>) -> Result<()> {
        if let Some(claim) = claim {
            self.guard_run_claim(claim)?;
        }
        let actor = self.actor()?;
        if actor.is_agent() && claim.is_none_or(|c| c.actor != actor.to_string()) {
            let mut error = Error::new(
                Code::NotPermitted,
                "agent lifecycle writes require their active claim",
            )
            .with_issue(issue_id);
            if self.session_claim(issue_id)?.is_some_and(|c| {
                c.actor == actor.to_string() && c.release_reason.as_deref() == Some("waiting")
            }) {
                error = error.with_hint(format!(
                    "waiting ended your claim; if chat resume is enabled, report an actual unmarked human reply in the original chat with `trk resume {issue_id} --chat-reply --message \"human reply\"`; otherwise ask a human to run `trk resume {issue_id} --message \"resume instructions\"`; marked trk deliveries never restore a claim"
                ));
            }
            return Err(error);
        }
        Ok(())
    }

    pub(crate) fn lease_deadline(&self, duration: jiff::SignedDuration) -> Result<String> {
        self.now
            .checked_add(duration)
            .map(fmt_ts)
            .map_err(|_| Error::new(Code::InvalidField, "lease deadline overflows"))
    }

    /// Claimant writes extend only their current managed authority.
    ///
    /// # Errors
    /// Fails if ownership cannot be checked or the new lease deadline cannot be stored.
    pub fn touch_lease(&self, issue_id: &str) -> Result<()> {
        let Some(claim) = self.active_claim(issue_id)? else {
            return Ok(());
        };
        // Maintenance stays available, but never renews a different authority.
        if claim.actor != self.actor_str()? || !self.run_authority_matches(&claim)? {
            return Ok(());
        }
        let until = self.lease_deadline(self.opts.agent_lease)?;
        self.conn.execute(
            "UPDATE claim SET lease_until = max(lease_until, ?3)
             WHERE issue_id = ?1 AND actor = ?2 AND released_at IS NULL AND lease_until IS NOT NULL",
            params![issue_id, self.actor_str()?, until],
        )?;
        Ok(())
    }

    fn release(&self, claim: &Claim, reason: &str, extra: Value) -> Result<()> {
        self.conn.execute(
            "UPDATE claim SET released_at = ?2, release_reason = ?3 WHERE id = ?1",
            params![claim.id, self.ts(), reason],
        )?;
        let mut p = json!({"claim": claim.id, "claimant": claim.actor, "reason": reason});
        if let (Value::Object(p), Value::Object(e)) = (&mut p, extra) {
            p.extend(e);
        }
        self.event(Some(&claim.issue_id), "release", p)?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Create / edit
    // ------------------------------------------------------------------

    fn new_id(
        &self,
        prefix: Option<&str>,
        mut candidate: impl FnMut(usize, &mut String),
    ) -> Result<String> {
        // Creation holds the IMMEDIATE write transaction from lookup through insert.
        let mut id = String::with_capacity(prefix.map_or(0, |p| p.len() + 1) + MIN_ID_LEN);
        if let Some(prefix) = prefix {
            id.push_str(prefix);
            id.push('-');
        }
        let suffix_start = id.len();
        let mut len = MIN_ID_LEN;
        loop {
            for _ in 0..ID_ATTEMPTS_PER_LENGTH {
                id.truncate(suffix_start);
                candidate(len, &mut id);
                if !self.issue_exists(&id)? {
                    return Ok(id);
                }
            }
            len += 1;
        }
    }

    fn check_tags<'a>(&self, tags: impl IntoIterator<Item = &'a String>) -> Result<()> {
        for tag in tags {
            if !self.opts.tags.contains_key(tag) {
                return Err(
                    Error::new(Code::InvalidField, format!("unknown tag '{tag}'"))
                        .with_detail("allowed", json!(self.opts.tags.keys().collect::<Vec<_>>()))
                        .with_hint("choose a tag from the configured [tags] definitions"),
                );
            }
        }
        Ok(())
    }

    fn field_content(
        &self,
        issue_type: &str,
        answers: Option<Vec<(String, String)>>,
    ) -> Result<crate::content::IssueContent> {
        let fields = self
            .opts
            .type_fields
            .as_ref()
            .and_then(|types| types.get(issue_type))
            .ok_or_else(|| {
                Error::new(
                    Code::InvalidField,
                    format!("no resolved fields for type '{issue_type}'"),
                )
                .with_hint(
                    "load the active type's field list before editing answers or changing type",
                )
            })?;
        fields.validate(issue_type, answers.unwrap_or_default())
    }

    ///
    /// # Errors
    /// Rejects invalid fields, missing dependencies and ID collisions that cannot be resolved.
    pub fn create(&self, new: NewIssue) -> Result<String> {
        self.create_with_candidates(new, |len, id| {
            let mut rng = rand::rng();
            let alphabet = ID_ALPHABET.as_bytes();
            id.extend((0..len).map(|_| char::from(alphabet[rng.random_range(0..alphabet.len())])));
        })
    }

    fn create_with_candidates(
        &self,
        new: NewIssue,
        candidate: impl FnMut(usize, &mut String),
    ) -> Result<String> {
        let issue_type = self
            .opts
            .filing_type(new.issue_type.as_deref(), new.repository.is_some())?;
        let title = new.title.trim().to_string();
        if title.is_empty() {
            return Err(Error::new(Code::InvalidField, "an issue needs a title")
                .with_hint("pass a title with trk create TITLE; discover required answers with trk fields --type TYPE --json"));
        }
        let priority = check_priority(new.priority.as_deref().unwrap_or(DEFAULT_PRIORITY))?;
        if let Some(difficulty) = &new.difficulty {
            check_difficulty(difficulty)?;
        }
        self.check_tags(&new.tags)?;
        let content = if self.opts.type_fields.is_some() {
            if !new.description.is_empty() {
                return Err(Error::new(
                    Code::InvalidField,
                    "named answers replace the generic description",
                )
                .with_hint("answer the selected type's resolved fields instead"));
            }
            Some(self.field_content(issue_type, new.answers)?)
        } else {
            if new.answers.is_some() {
                return Err(Error::new(
                    Code::InvalidField,
                    "named answers require a resolved field list",
                ));
            }
            None
        };
        if let Some(epic) = &new.epic {
            self.check_epic_assignment(epic)?;
        }
        let followup_of = new
            .followup_of
            .as_deref()
            .map(|p| self.resolve_id(p))
            .transpose()?;
        let blocked_by = new
            .blocked_by
            .iter()
            .map(|b| self.resolve_id(b))
            .collect::<Result<Vec<_>>>()?;
        let blocks = new
            .blocks
            .iter()
            .map(|b| self.resolve_id(b))
            .collect::<Result<Vec<_>>>()?;
        let id = if let Some(id) = new.id {
            if !is_canonical_issue_id(&id) {
                return Err(bad_args(format!(
                    "id '{id}' must have at least {MIN_ID_LEN} lowercase base32 characters ({ID_ALPHABET}), optionally preceded by a prefix of 1–{} ASCII lowercase letters or digits and a hyphen",
                    IssuePrefix::MAX_LEN
                )));
            }
            if self.issue_exists(&id)? {
                return Err(bad_args(format!("issue '{id}' already exists")));
            }
            id
        } else {
            let prefix = new.repository.as_ref().map(|checkout| {
                self.opts.issue_prefix.as_ref().map_or_else(
                    || Cow::Owned(checkout_issue_prefix(&checkout.primary_root)),
                    |prefix| Cow::Borrowed(prefix.as_str()),
                )
            });
            self.new_id(prefix.as_deref(), candidate)?
        };
        let repository_id = new
            .repository
            .as_ref()
            .map(|r| self.associate(r))
            .transpose()?;
        self.conn.execute(
            "INSERT INTO issue (id, state, title, description, priority, type,
                                created_by, created_at, updated_at, epic, blocker_mode, difficulty, content, tags, repository_id)
             VALUES (?1, 'open', ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                id,
                title,
                new.description,
                priority,
                issue_type,
                self.actor_str()?,
                self.ts(),
                new.epic,
                new.blocker_mode.as_str(),
                new.difficulty,
                content.as_ref().map(serde_json::to_string).transpose()?,
                serde_json::to_string(&new.tags)?,
                repository_id,
            ],
        )?;
        let mut payload = json!({
            "title": title,
            "description": new.description, "priority": priority,
            "difficulty": new.difficulty, "type": issue_type,
            "blocker_mode": new.blocker_mode,
            "tags": new.tags,
            "followup_of": followup_of,
        });
        if let Some(repository_id) = repository_id {
            payload["repository_id"] = json!(repository_id);
        }
        if let Some(content) = content {
            payload["content"] = json!(content);
        }
        self.event(Some(&id), "create", payload)?;
        if let Some(epic) = &new.epic {
            self.event(
                Some(&id),
                "set",
                json!({"changes": {"epic": {"from": null, "to": epic}}}),
            )?;
        }
        for b in &blocked_by {
            self.dep_insert(b, &id)?;
        }
        for b in &blocks {
            self.dep_insert(&id, b)?;
        }
        if let Some(p) = &followup_of {
            self.touch_lease(p)?;
        }
        Ok(id)
    }

    fn edit_tags(
        &self,
        issue: &mut Issue,
        changes: &mut Map<String, Value>,
        e: &mut Edit,
    ) -> Result<()> {
        // Explicit additions must be valid even when a later removal cancels
        // them. Replacement documents may round-trip existing orphan tags.
        self.check_tags(&e.add_tags)?;
        if let Some(tags) = &e.tags {
            self.check_tags(tags.difference(&issue.tags))?;
        }
        if e.tags.is_some() || e.clear_tags || !e.add_tags.is_empty() || !e.remove_tags.is_empty() {
            let mut tags = if e.clear_tags {
                BTreeSet::new()
            } else {
                e.tags.take().unwrap_or_else(|| issue.tags.clone())
            };
            tags.append(&mut e.add_tags);
            tags.retain(|tag| !e.remove_tags.contains(tag));
            if tags != issue.tags {
                changes.insert("tags".into(), json!({"from": issue.tags, "to": tags}));
                issue.tags = tags;
            }
        }
        Ok(())
    }

    /// Change the authored fields. Returns `{field: {from, to}}`.
    ///
    /// # Errors
    /// Rejects incompatible answers, forbidden repository moves and invalid field changes.
    pub fn edit(&self, id: &str, mut e: Edit) -> Result<Map<String, Value>> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let mut changes = Map::new();
        self.edit_tags(&mut issue, &mut changes, &mut e)?;
        let target_type = e.issue_type.as_deref().unwrap_or(&issue.issue_type).trim();
        let type_changed = target_type != issue.issue_type;
        if e.repository.is_some() {
            self.check_reassignment(&issue)?;
        }
        if e.issue_type.is_some() || e.repository.is_some() || e.answers.is_some() {
            let has_repository = e
                .repository
                .as_ref()
                .map_or(issue.repository_id.is_some(), Option::is_some);
            self.opts.filing_type(Some(target_type), has_repository)?;
        }
        if let Some(repository) = &e.repository {
            // An unchanged answer set keeps its filing-time labels, order and
            // provenance. A different contract requires explicit replacement.
            if !type_changed
                && e.answers.is_none()
                && let Some(types) = &self.opts.type_fields
            {
                let fields = &types[target_type].fields;
                let compatible = match &issue.content {
                    crate::content::IssueContent::Fields { answers, .. } => {
                        fields.len() == answers.len()
                            && fields.iter().all(|name| answers.contains_key(name))
                    }
                    crate::content::IssueContent::LegacyDescription { .. } => fields.is_empty(),
                };
                if !compatible {
                    return Err(Error::new(
                        Code::InvalidField,
                        "supply complete answers for the destination catalog",
                    )
                    .with_detail("allowed", json!(fields))
                    .with_hint("inspect trk fields --type TYPE in the target context and supply every --field NAME=TEXT"));
                }
            }
            let to = repository.as_ref().map(|r| self.associate(r)).transpose()?;
            if to != issue.repository_id {
                let origin = self
                    .opts
                    .type_fields
                    .as_ref()
                    .map(|types| &types[target_type].origin);
                changes.insert(
                    "repository_id".into(),
                    json!({
                        "from": issue.repository_id, "to": to, "origin": origin,
                    }),
                );
                issue.repository_id = to;
            }
        }
        let content = if e.answers.is_some()
            || (type_changed
                && (self.opts.type_fields.is_some()
                    || matches!(issue.content, crate::content::IssueContent::Fields { .. })))
        {
            Some(self.field_content(target_type, e.answers)?)
        } else {
            None
        };
        if e.description.is_some()
            && (content.is_some()
                || matches!(issue.content, crate::content::IssueContent::Fields { .. }))
        {
            return Err(Error::new(
                Code::InvalidField,
                "named answers replace the generic description",
            )
            .with_hint("edit the selected type's resolved fields instead"));
        }
        if let Some(content) = content
            && content != issue.content
        {
            changes.insert(
                "content".into(),
                json!({"from": issue.content, "to": content}),
            );
            issue.content = content;
            issue.description.clear();
        }
        if let Some(t) = e.title {
            let t = t.trim().to_string();
            if t.is_empty() {
                return Err(Error::new(Code::InvalidField, "the title cannot be empty"));
            }
            if t != issue.title {
                changes.insert("title".into(), json!({"from": issue.title, "to": t}));
                issue.title = t;
            }
        }
        if let Some(d) = e.description
            && d != issue.description
        {
            changes.insert(
                "description".into(),
                json!({"from": issue.description, "to": d}),
            );
            issue.description = d;
            issue.content = crate::content::IssueContent::LegacyDescription {
                text: issue.description.clone(),
            };
        }
        if let Some(p) = e.priority {
            let p = check_priority(&p)?;
            if p != issue.priority {
                changes.insert("priority".into(), json!({"from": issue.priority, "to": p}));
                issue.priority = p;
            }
        }
        if let Some(difficulty) = e.difficulty {
            if let Some(value) = &difficulty {
                check_difficulty(value)?;
            }
            if difficulty != issue.difficulty {
                changes.insert(
                    "difficulty".into(),
                    json!({"from": issue.difficulty, "to": difficulty}),
                );
                issue.difficulty = difficulty;
            }
        }
        if type_changed {
            let t = target_type.to_owned();
            changes.insert("type".into(), json!({"from": issue.issue_type, "to": t}));
            issue.issue_type = t;
        }
        if let Some(epic) = e.epic {
            if let Some(name) = &epic {
                self.check_epic_assignment(name)?;
            }
            if epic != issue.epic {
                changes.insert("epic".into(), json!({"from": issue.epic, "to": epic}));
                issue.epic = epic;
            }
        }
        if let Some(mode) = e.blocker_mode
            && mode != issue.blocker_mode
        {
            changes.insert(
                "blocker_mode".into(),
                json!({"from": issue.blocker_mode, "to": mode}),
            );
            issue.blocker_mode = mode;
        }
        if changes.is_empty() {
            return Ok(changes);
        }
        if changes.contains_key("repository_id") {
            self.conn.execute(
                "UPDATE issue SET repository_id = ?2 WHERE id = ?1",
                params![id, issue.repository_id],
            )?;
        }
        if changes.contains_key("tags") {
            self.conn.execute(
                "UPDATE issue SET tags = ?2 WHERE id = ?1",
                params![id, serde_json::to_string(&issue.tags)?],
            )?;
        }
        if changes.contains_key("content") {
            self.conn.execute(
                "UPDATE issue SET content = ?2 WHERE id = ?1",
                params![id, issue.content.storage_json()?],
            )?;
        }
        self.save_issue(&issue)?;
        self.event(Some(&id), "set", json!({"changes": changes}))?;
        if changes.contains_key("blocker_mode") {
            self.refresh_blockers(&id)?;
        }
        self.touch_lease(&id)?;
        Ok(changes)
    }

    // ------------------------------------------------------------------
    // Claims
    // ------------------------------------------------------------------

    /// Unsatisfied blockers, or none when the issue's blocker mode is satisfied.
    ///
    /// # Errors
    /// Returns an error if the incoming dependencies cannot be queried.
    pub fn blocked_by(&self, id: &str) -> Result<Vec<String>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT src FROM ({}) WHERE dst = ?1 ORDER BY src",
            crate::query::BLOCKING_EDGES
        ))?;
        let v = st
            .query_map([id], |r| r.get(0))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    ///
    /// # Errors
    /// Fails for unavailable or blocked issues, conflicting ownership or an invalid lease.
    pub fn claim(&self, id: &str, opts: ClaimOpts) -> Result<Claim> {
        let issue = self.resolve_id(id)?;
        if self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM queue_execution WHERE issue_id=?1
             AND phase IN ('delivering','replacing','cleanup'))",
            [&issue],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(
                Error::new(Code::Busy, "session delivery or cleanup is reserved").with_issue(issue),
            );
        }
        self.claim_with_lineage(&issue, opts, None)
    }

    fn claim_with_lineage(
        &self,
        id: &str,
        opts: ClaimOpts,
        lineage: Option<(&Claim, u32, &Value)>,
    ) -> Result<Claim> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let me = self.actor_str()?;
        if let Some(obo) = &opts.on_behalf_of {
            self.ensure_actor(&me, Some(obo))?;
        }
        let existing = self.active_claim(&id)?;
        if let Some(c) = &existing
            && c.actor == me
            && !opts.force
        {
            self.guard_run_claim(c)?;
            return Ok(c.clone());
        }
        // A fresh claim is not session recovery: actor/worktree strings do not
        // prove the session's terminal identity. Check all history so a replaced session cannot
        // reclaim either, and do this before ending a claim or resetting wakes.
        if self.actor()?.is_agent() {
            let launched_claim: Option<i64> = self
                .conn
                .query_row(
                    "SELECT id FROM claim WHERE issue_id = ?1 AND actor = ?2
                     AND (agent IS NOT NULL OR terminal IS NOT NULL OR launcher IS NOT NULL OR run_id IS NOT NULL)
                     ORDER BY id DESC LIMIT 1",
                    params![id, me],
                    |r| r.get(0),
                )
                .optional()?;
            if let Some(previous) = launched_claim {
                let hint = if issue.state == State::Waiting {
                    format!(
                        "ask a human to run `trk resume {id} \"resume instructions\"` to validate and resume the original waiting session, or reopen it and start a tracked replacement with `trk run {id}`"
                    )
                } else {
                    format!(
                        "ask a human to inspect `trk show {id}` and start a tracked replacement with `trk run {id}` once the issue is open; do not reuse the old session identity with `trk claim`"
                    )
                };
                return Err(Error::new(
                    Code::NotPermitted,
                    format!("{id}: a launched session cannot acquire a fresh claim with the same actor; wake routing cannot be safely recovered by trk claim"),
                )
                .with_issue(&id)
                .with_detail("previous_claim", previous)
                .with_hint(hint));
            }
        }
        let lease = opts.lease.or(if self.actor()?.is_agent() {
            Some(self.opts.agent_lease)
        } else {
            None
        });
        let lease_until = lease.map(|d| self.lease_deadline(d)).transpose()?;
        let mut stolen_from = None;
        if let Some(c) = &existing {
            if !opts.force {
                return Err(Error::new(
                    Code::ClaimedByOther,
                    format!("{id} is claimed by {}", c.actor),
                )
                .with_issue(&id)
                .with_detail("claimant", c.actor.clone())
                .with_hint(format!("trk claim {id} --force")));
            }
            self.release(c, "stolen", json!({"from": "claimed", "to": "claimed"}))?;
            stolen_from = Some(c.actor.clone());
        } else {
            if issue.state != State::Open {
                let hint = match issue.state {
                    State::Waiting | State::Closed => format!("trk reopen {id}"),
                    _ => String::new(),
                };
                let mut e = Self::invalid_state(&issue, "only open issues can be claimed");
                if !hint.is_empty() {
                    e = e.with_hint(hint);
                }
                return Err(e);
            }
            let blockers = self.blocked_by(&id)?;
            if !blockers.is_empty() {
                return Err(Error::new(
                    Code::Blocked,
                    format!("{id} is blocked by {}", blockers.join(", ")),
                )
                .with_issue(&id)
                .with_detail("blocked_by", json!(blockers))
                .with_hint("complete the required blockers as done, or remove the edge with `trk dep remove`"));
            }
            issue.state = State::Claimed;
        }
        if let Some(path) = opts.worktree.as_deref() {
            self.check_adopted_path(&id, path)?;
        }
        self.check_gc_overlap(opts.worktree.as_deref(), opts.terminal.as_deref())?;
        issue.wake_count = lineage.map_or(0, |(_, count, _)| count);
        self.save_issue(&issue)?;
        self.conn.execute(
            "INSERT INTO claim (issue_id, actor, claimed_at, lease_until, worktree, host, agent, terminal, launcher)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![id, me, self.ts(), lease_until, opts.worktree, opts.host, opts.agent, opts.terminal, opts.launcher],
        )?;
        let claim_id = self.conn.last_insert_rowid();
        let mut p = json!({
            "claim": claim_id, "lease_until": lease_until, "worktree": opts.worktree,
            "host": opts.host, "agent": opts.agent, "terminal": opts.terminal,
        });
        if let Some(launcher) = opts.launcher {
            p["launcher"] = Value::String(launcher);
        }
        if let Some(s) = stolen_from {
            p["stolen_from"] = json!(s);
        }
        if let Some((previous, _, cause)) = lineage {
            p["replaced_from"] = json!(previous.id);
            p["restoration_cause"] = cause.clone();
            if cause["result"] == "pass_woken" {
                p["pass_woken"] = cause.clone();
            }
        }
        self.event(Some(&id), "claim", p)?;
        self.active_claim(&id)?
            .ok_or_else(|| Error::new(Code::Internal, "claim vanished"))
    }

    /// Bind the launching claimant's session after the terminal address is known.
    ///
    /// # Errors
    /// Rejects a stale or foreign claim or a terminal reserved for cleanup.
    pub fn bind_terminal(&self, id: &str, terminal: &str) -> Result<()> {
        let id = self.resolve_id(id)?;
        let issue = self.issue(&id)?;
        let claim = self
            .active_claim(&id)?
            .ok_or_else(|| Self::invalid_state(&issue, "it is not claimed"))?;
        if claim.actor != self.actor_str()? {
            return Err(Error::new(
                Code::NotClaimant,
                format!("{id} is claimed by {}", claim.actor),
            )
            .with_issue(&id));
        }
        self.guard_run_claim(&claim)?;
        self.bind_claim_terminal(&claim, terminal, None)
    }

    pub(crate) fn bind_claim_terminal(
        &self,
        claim: &Claim,
        terminal: &str,
        wait_id: Option<&str>,
    ) -> Result<()> {
        self.check_gc_overlap(None, Some(terminal))?;
        self.conn.execute(
            "UPDATE claim SET terminal = ?2 WHERE id = ?1",
            params![claim.id, terminal],
        )?;
        let mut binding = json!({"claim": claim.id, "changes": {
            "claim.terminal": {"from": claim.terminal, "to": terminal}
        }});
        if let Some(run_id) = &claim.run_id {
            let worker = self
                .conn
                .query_row(
                    "UPDATE run SET terminal = ?2 WHERE id = ?1 AND current_claim = ?3
                 AND (ended_at IS NULL OR (outcome='session_ended' AND ?4 IS NOT NULL))
                 RETURNING worker IS NOT NULL",
                    params![run_id, terminal, claim.id, wait_id],
                    |row| row.get::<_, bool>(0),
                )
                .optional()?
                .ok_or_else(|| Error::new(Code::InvalidState, "terminal owner changed"))?;
            if worker {
                binding["worker_route"] = json!(run_id);
                binding["pending"] = json!(false);
            }
        }
        if let Some(wait_id) = wait_id {
            binding["launch_wait"] = json!(wait_id);
        }
        self.event(Some(&claim.issue_id), "set", binding)?;
        Ok(())
    }

    fn to_open(&self, issue: &mut Issue, claim: &Claim, extra: Value) -> Result<()> {
        issue.state = State::Open;
        self.save_issue(issue)?;
        let mut p = json!({"from": "claimed", "to": "open"});
        if let (Value::Object(p), Value::Object(e)) = (&mut p, extra) {
            p.extend(e);
        }
        self.release(claim, "unclaimed", p)
    }

    /// Release the active claim and return the issue to open.
    ///
    /// # Errors
    /// Rejects an absent claim, stale authority or an unauthorized release.
    pub fn release_claim(&self, id: &str, force: bool, note: Option<&str>) -> Result<()> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let claim = self.active_claim(&id)?;
        let Some(c) = claim.clone() else {
            return Err(Self::invalid_state(&issue, "it is not claimed"));
        };
        if self.actor()?.is_agent() || self.opts.run_authority.is_some() {
            self.agent_gate(&id, claim.as_ref())?;
        }
        let forced = self.claimant_check(&issue, claim.as_ref(), force, "release")?;
        // The note goes first: it is written while the claim still exists.
        if let Some(n) = note {
            self.note(&id, n, None)?;
        }
        self.to_open(&mut issue, &c, json!({"forced": forced}))
    }

    /// Reap an ended session's claim, excluding launches not yet confirmed started.
    /// A missing terminal is not proof of an ended session while launch is pending.
    ///
    /// # Errors
    /// Fails if claim history or the release cannot be recorded.
    pub fn reap(&self, id: &str, why: &str) -> Result<bool> {
        let claim = self
            .active_claim(id)?
            .ok_or_else(|| not_found("active claim on", id))?;
        let pending: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM worker_attempt
             WHERE claim = ?1 AND phase IN ('reserved', 'launching'))
             OR EXISTS(SELECT 1 FROM run WHERE id = ?2 AND current_claim = ?1
                 AND phase = 'launching' AND ended_at IS NULL)",
            params![claim.id, claim.run_id],
            |row| row.get(0),
        )?;
        if pending {
            return Ok(false);
        }
        let mut issue = self.issue(id)?;
        self.note(id, why, None)?;
        self.to_open(&mut issue, &claim, json!({"reaped": true}))?;
        Ok(true)
    }

    ///
    /// # Errors
    /// Rejects a missing or foreign claim, stale authority or an unrepresentable deadline.
    pub fn renew(&self, id: &str, lease: Option<jiff::SignedDuration>) -> Result<Claim> {
        let id = self.resolve_id(id)?;
        let issue = self.issue(&id)?;
        let c = self
            .active_claim(&id)?
            .ok_or_else(|| Self::invalid_state(&issue, "it is not claimed"))?;
        if c.actor != self.actor_str()? {
            return Err(
                Error::new(Code::NotClaimant, format!("{id} is claimed by {}", c.actor))
                    .with_issue(&id),
            );
        }
        self.guard_run_claim(&c)?;
        let lease = lease.or(if c.lease_until.is_some() {
            Some(self.opts.agent_lease)
        } else {
            None
        });
        if let Some(d) = lease {
            self.conn.execute(
                "UPDATE claim SET lease_until = ?2 WHERE id = ?1",
                params![c.id, self.lease_deadline(d)?],
            )?;
        }
        self.active_claim(&id)?
            .ok_or_else(|| Error::new(Code::Internal, "claim vanished"))
    }

    // ------------------------------------------------------------------
    // Close / wait / reopen
    // ------------------------------------------------------------------

    /// Close from open, claimed or waiting.
    ///
    /// # Errors
    /// Rejects an invalid reason, an already closed issue or insufficient authority.
    pub fn close(&self, id: &str, reason: &str, note: Option<&str>, force: bool) -> Result<()> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let claim = self.active_claim(&id)?;
        if self.actor()?.is_agent() || self.opts.run_authority.is_some() {
            self.agent_gate(&id, claim.as_ref())?;
        }
        if issue.is_closed() {
            return Err(Self::invalid_state(&issue, "it is already closed"));
        }
        if !CLOSE_REASONS.contains(&reason) {
            return Err(Error::new(
                Code::InvalidField,
                format!("invalid close reason '{reason}'"),
            )
            .with_issue(&id)
            .with_detail("allowed", json!(CLOSE_REASONS)));
        }
        let forced = self.claimant_check(&issue, claim.as_ref(), force, "close")?;
        self.guard_publication(&id)?;
        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
            self.note(&id, n, None)?;
        }
        let from = issue.state;
        issue.state = State::Closed;
        issue.close_reason = Some(reason.to_string());
        issue.closed_at = Some(self.ts());
        Self::clear_waiting(&mut issue);
        self.save_issue(&issue)?;
        self.event(
            Some(&id),
            "close",
            json!({"from": from, "reason": reason, "forced": forced}),
        )?;
        if let Some(c) = claim {
            self.release(&c, "closed", json!({}))?;
        }
        self.refresh_dependents(&id)
    }

    /// End a claim with a manual wait for a human decision.
    /// On a waiting issue this replaces its accepted wait.
    ///
    /// # Errors
    /// Rejects an invalid transition, missing reason or unauthorized claim.
    pub fn wait(&self, id: &str, opts: WaitOpts) -> Result<()> {
        self.accept_wait(id, opts, None)
    }

    /// Accept the resolver's pinned snapshot without running a handler.
    ///
    /// # Errors
    /// Rejects an invalid wait, an incompatible gate or a stale session.
    pub fn wait_gated(&self, id: &str, reason: &str, gate: crate::waits::GatedWait) -> Result<()> {
        gate.validate()?;
        self.accept_wait(
            id,
            WaitOpts {
                reason: Some(reason.into()),
                ..Default::default()
            },
            Some(gate),
        )
    }

    fn accept_wait(
        &self,
        id: &str,
        opts: WaitOpts,
        gate: Option<crate::waits::GatedWait>,
    ) -> Result<()> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let claim = self.active_claim(&id)?;
        self.agent_gate(&id, claim.as_ref())?;
        self.guard_publication(&id)?;
        // An imported wait has evidence, not a session. Replacing it in place
        // would let a new executable gate inherit the historical claim/worktree.
        if issue.state == State::Waiting
            && self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM import_mapping WHERE entity_kind='accepted_wait'
             AND destination_key=(SELECT wait_id FROM accepted_wait WHERE issue_id=?1
                                  ORDER BY revision DESC LIMIT 1))",
                [&id],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err(Self::invalid_state(
                &issue,
                "imported waits are historical; reopen and claim the issue before submitting a new wait",
            ));
        }
        let original_claim = claim.clone().or(self.latest_claim(&id)?);
        let reason = opts
            .reason
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        if reason.is_none() {
            return Err(
                Error::new(Code::InvalidField, "waiting needs a pending-work reason")
                    .with_issue(&id)
                    .with_hint(format!("trk wait {id} --reason TEXT")),
            );
        }
        if gate
            .as_ref()
            .is_some_and(|gate| gate.on_pass == OnPass::Wake)
        {
            let waiting_claim = if claim.is_none() && issue.state == State::Waiting {
                self.latest_claim(&id)?.filter(|c| {
                    c.release_reason.as_deref() == Some("waiting") && c.released_at.is_some()
                })
            } else {
                None
            };
            let session = claim.as_ref().or(waiting_claim.as_ref());
            let retired_host =
                if let Some(run_id) = session.and_then(|claim| claim.run_id.as_deref()) {
                    self.host_managed(run_id)? || self.omp_binding(run_id)?.is_some()
                } else {
                    false
                };
            // Native Rex sessions have a durable terminal route, not a configured send template.
            let direct_rex_route = if let Some(session) = session
                && let Some(run_id) = session.run_id.as_deref()
            {
                let run = self.run_record(run_id)?;
                matches!(
                    run.harness.as_deref(),
                    Some("omp" | "claude" | "claude-code" | "codex" | "pi")
                ) && run.omp.is_none()
                    && run
                        .rex
                        .as_ref()
                        .is_some_and(|rex| rex.registered && rex.block_id == session.terminal)
            } else {
                false
            };
            let route_error = match session {
                None => Some("the selected waiting session has no claim"),
                Some(_) if retired_host => Some(
                    "the selected session used the removed embedded host; start a new native run",
                ),
                Some(c) if c.terminal.as_deref().is_none_or(|t| t.trim().is_empty()) => {
                    Some("the selected session has no terminal")
                }
                Some(c) if c.host.as_deref().is_none_or(|h| h.trim().is_empty()) => {
                    Some("the selected session has no known host")
                }
                Some(c)
                    if crate::system::hostname()
                        .is_none_or(|host| c.host.as_deref() != Some(host)) =>
                {
                    Some("the selected session host is unknown or nonlocal")
                }
                Some(c) if c.launcher.as_deref().is_none_or(|l| l.trim().is_empty()) => {
                    Some("the selected session has no named launcher")
                }
                Some(c)
                    if !direct_rex_route
                        && self.opts.routable_launchers.as_ref().is_some_and(|names| {
                            !names
                                .iter()
                                .any(|name| Some(name.as_str()) == c.launcher.as_deref())
                        }) =>
                {
                    Some("the selected launcher has no configured send route")
                }
                Some(_) => None,
            };
            if let Some(reason) = route_error {
                return Err(Error::new(Code::InvalidField, format!("on_pass wake is unroutable: {reason}"))
                    .with_issue(&id)
                    .with_hint(format!(
                        "your claim is retained; use a manual decision wait, or release the claim before asking the human to start a tracked replacement with `trk run {id}`"
                    )));
            }
            if let Some(session) = session
                && self.pass_wake_allowance(&id, session.id)?.0
            {
                return Err(Error::new(
                    Code::InvalidState,
                    "this session already woke after a successful condition; enter a manual decision wait and ask the human to resume with --allow-pass-wake for one further successful wake",
                ).with_issue(&id));
            }
        }
        let from = issue.state;
        let forced = match from {
            State::Claimed => {
                self.claimant_check(&issue, claim.as_ref(), opts.force, "set waiting")?
            }
            State::Waiting => false,
            _ => {
                return Err(
                    Self::invalid_state(&issue, "only a claimed issue can start waiting")
                        .with_hint(format!("trk claim {id}")),
                );
            }
        };
        if from == State::Claimed {
            issue.wait_cwd = claim.as_ref().and_then(|c| c.worktree.clone());
        }
        issue.state = State::Waiting;
        issue.waiting_reason = reason;
        issue.waiting_on_pass = gate.as_ref().map_or(OnPass::Close, |gate| gate.on_pass);
        let observes_blockers = gate
            .as_ref()
            .is_some_and(crate::waits::GatedWait::observes_blockers);
        issue.check_interval = gate
            .as_ref()
            .filter(|_| !observes_blockers)
            .map(|gate| gate.schedule.interval_seconds);
        // Manual waits have no execution defaults or due time.
        issue.next_check_at = gate
            .as_ref()
            .map(|gate| gate.schedule.next_check_at.clone());
        issue.last_check_at = None;
        self.save_issue(&issue)?;
        let wait_id = format!("wait-{}", uuid::Uuid::new_v4());
        self.event(
            Some(&id),
            "wait",
            json!({
                "wait_id": wait_id,
                "kind": if gate.is_some() { "gated" } else { "manual" },
                "gate": gate.as_ref().map(|gate| gate.gate.as_str()),
                "from": from, "reason": issue.waiting_reason,
                "interval": issue.check_interval, "cwd": issue.wait_cwd, "forced": forced,
                "on_pass": issue.waiting_on_pass,
            }),
        )?;
        if let Some(c) = claim {
            self.release(&c, "waiting", json!({}))?;
        }
        let payload = if let Some(gate) = gate {
            crate::waits::WaitPayload::Gated {
                gate: Box::new(gate),
            }
        } else {
            crate::waits::WaitPayload::Manual
        };
        self.persist_wait(
            &id,
            wait_id,
            original_claim,
            issue.waiting_reason.clone().unwrap_or_default(),
            payload,
        )?;
        if observes_blockers {
            self.refresh_blockers(&id)?;
        }
        Ok(())
    }

    /// Return a waiting or closed issue to open.
    ///
    /// # Errors
    /// Fails for ineligible states, conflicting cleanup or an unauthorized session.
    pub fn reopen(&self, id: &str, note: Option<&str>) -> Result<()> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        if self.opts.run_authority.is_some()
            && let Some(claim) = self.latest_claim(&id)?
        {
            self.guard_run_claim(&claim)?;
        }
        if self.actor()?.is_agent()
            && issue.state == State::Waiting
            && let Some(claim) = self.session_claim(&id)?
            && claim.actor == self.actor_str()?
            && (claim.agent.is_some()
                || claim.terminal.is_some()
                || claim.launcher.is_some()
                || claim.run_id.is_some())
        {
            return Err(Error::new(
                Code::NotPermitted,
                "the original launched session cannot reopen its own waiting issue",
            )
            .with_issue(&id)
            .with_hint(format!(
                "use `trk resume {id} --chat-reply --message \"human reply\"` only after an eligible unmarked human reply; otherwise ask the human to resume or reopen the issue"
            )));
        }
        if !matches!(issue.state, State::Waiting | State::Closed) {
            return Err(Self::invalid_state(
                &issue,
                "only waiting or closed issues can be reopened",
            ));
        }
        self.guard_publication(&id)?;
        let reserved: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM gc_reservation WHERE issue_id = ?1
             UNION ALL SELECT 1 FROM queue_execution WHERE issue_id=?1 AND phase='cleanup')",
            [&id],
            |r| r.get(0),
        )?;
        if reserved {
            return Err(Self::invalid_state(
                &issue,
                "garbage collection is running for this issue",
            )
            .with_hint(format!(
                "retry `trk reopen {id}` after garbage collection finishes"
            )));
        }
        if let Some(n) = note.filter(|n| !n.trim().is_empty()) {
            self.note(&id, n, None)?;
        }
        let from = issue.state;
        issue.state = State::Open;
        issue.close_reason = None;
        issue.closed_at = None;
        Self::clear_waiting(&mut issue);
        self.save_issue(&issue)?;
        self.event(Some(&id), "reopen", json!({"from": from}))?;
        if from == State::Closed {
            self.refresh_dependents(&id)?;
        }
        Ok(())
    }

    /// Human authorization to continue the original waiting session. The caller
    /// must hold the waiting queue lock and establish liveness before calling.
    ///
    /// # Errors
    /// Rejects unauthorized, changed or no longer restorable waiting sessions.
    pub fn resume(
        &self,
        id: &str,
        previous_claim: i64,
        revision: i64,
        message: &str,
        allow_pass_wake: bool,
    ) -> Result<Claim> {
        self.resume_human_gate(id)?;
        self.guard_publication(id)?;
        if message.trim().is_empty() {
            return Err(bad_args("resume needs a nonempty human message"));
        }
        let mut issue = self.issue(id)?;
        if issue.state != State::Waiting
            || self.active_claim(id)?.is_some()
            || self.issue_revision(id)? != revision
        {
            return Err(Self::invalid_state(
                &issue,
                "waiting session changed; resume refused",
            ));
        }
        let previous = self
            .session_claim(id)?
            .filter(|c| {
                c.id == previous_claim
                    && c.release_reason.as_deref() == Some("waiting")
                    && c.released_at.is_some()
                    && c.terminal.as_ref().is_some_and(|t| !t.trim().is_empty())
                    && ActorId::parse(&c.actor).is_ok_and(|a| a.is_agent())
            })
            .ok_or_else(|| {
                Self::invalid_state(&issue, "original waiting session changed or is absent")
            })?;
        self.require_capacity(&previous)?;
        let authorization = self.note(
            id,
            &format!(
                "Human authorized resuming the original waiting session:\n\n{}",
                message.trim()
            ),
            None,
        )?;
        let pending_reason = issue.waiting_reason.clone();
        let wait_id = self.accepted_wait(id)?.map(|wait| wait.wait_id);
        let pass_wake_authorization = if allow_pass_wake {
            Some(self.event(
                Some(id),
                "note",
                json!({
                    "body": "Human authorized one further successful pass wake for the original session.",
                    "pass_wake_authorized": {
                        "previous_claim": previous.id, "wait_id": wait_id,
                        "wait_revision": revision, "resume_event": authorization,
                        "message": message, "allowance": 1,
                    },
                }),
            )?)
        } else {
            None
        };
        issue.state = State::Claimed;
        Self::clear_waiting(&mut issue);
        self.save_issue(&issue)?;
        let cause = json!({
            "kind": "human_resume", "event": authorization, "event_id": authorization,
            "wait_id": wait_id, "wait_revision": revision, "actor": self.actor_str()?,
            "message": message, "reason": pending_reason,
            "pass_wake_authorization": pass_wake_authorization,
        });
        self.restore_waiting_claim(id, &previous, &cause)?;
        self.active_claim(id)?
            .ok_or_else(|| Error::new(Code::Internal, "restored claim vanished"))
    }

    /// Record a validated human request if it cannot execute immediately.
    ///
    /// # Errors
    /// Rejects agents, blank messages and superseded waits or claims.
    pub fn defer_human_resume(
        &self,
        previous: &Claim,
        wait_id: &str,
        message: &str,
        allow_pass_wake: bool,
        start_if_gone: bool,
    ) -> Result<bool> {
        self.resume_human_gate(&previous.issue_id)?;
        self.guard_publication(&previous.issue_id)?;
        if message.trim().is_empty()
            || self
                .accepted_wait(&previous.issue_id)?
                .is_none_or(|w| w.wait_id != wait_id)
            || self
                .session_claim(&previous.issue_id)?
                .is_none_or(|c| !c.matches_waiting_session(previous))
        {
            return Err(Error::new(
                Code::InvalidState,
                "waiting session changed; resume refused",
            ));
        }
        self.defer(
            previous,
            &crate::worker::Continuation::Human {
                message: message.into(),
                allow_pass_wake,
                start_if_gone,
            },
        )
    }

    /// Consume the exact wait and claim for a fresh launch in the same write
    /// transaction. The caller must hold the queue lock and confirm absence.
    ///
    /// # Errors
    /// Rejects stale waiting evidence, missing authorization or a failed replacement claim.
    pub fn claim_replacing_wait(
        &self,
        previous: &Claim,
        wait_id: &str,
        revision: i64,
        message: &str,
        opts: ClaimOpts,
    ) -> Result<Option<crate::worker::WorkerAttempt>> {
        let id = previous.issue_id.as_str();
        let authorizer = opts
            .on_behalf_of
            .as_deref()
            .map(ActorId::parse)
            .transpose()?
            .filter(|actor| !actor.is_agent())
            .ok_or_else(|| {
                Error::new(
                    Code::NotPermitted,
                    "only a human may authorize a resume replacement",
                )
                .with_issue(id)
            })?;
        if message.trim().is_empty() {
            return Err(bad_args("resume needs a nonempty human message"));
        }
        let issue = self.issue(id)?;
        if issue.state != State::Waiting
            || self.active_claim(id)?.is_some()
            || self.issue_revision(id)? != revision
            || self
                .accepted_wait(id)?
                .is_none_or(|wait| wait.wait_id != wait_id)
            || self
                .session_claim(id)?
                .is_none_or(|claim| claim.id != previous.id)
        {
            return Err(Self::invalid_state(
                &issue,
                "waiting session changed; replacement refused",
            ));
        }
        let human = Ctx {
            actor: Some(authorizer),
            ..*self
        };
        human.ensure_actor(&human.actor_str()?, None)?;
        let worker = self.require_replacement_capacity(previous)?;
        human.reopen(id, None)?;
        let claim = || self.claim_with_lineage(id, opts, None);
        let attempt = if let Some(name) = worker {
            Some(self.reserve_worker_with(&name, id, claim)?)
        } else {
            claim()?;
            None
        };
        let claim = self
            .active_claim(id)?
            .ok_or_else(|| Error::new(Code::Internal, "replacement claim vanished"))?;
        human.event(
            Some(id),
            "note",
            json!({
                "body": format!(
                    "Human authorized a replacement for the confirmed-gone waiting session.\n\n\
                     Previous wait: {}\n\nInstructions:\n\n{message}",
                    issue.waiting_reason.as_deref().unwrap_or("(no reason recorded)"),
                ),
                "resume": {
                    "result": "replacement_authorized", "wait_id": wait_id,
                    "wait_revision": revision, "previous_claim": previous.id,
                    "previous_run": previous.run_id, "claim": claim.id, "message": message,
                },
            }),
        )?;
        Ok(attempt)
    }

    /// Admit a queue replacement atomically with the exact result, wake
    /// allowance, work ownership and normal ready claim.
    ///
    /// # Errors
    /// Rejects stale result evidence, exhausted wake allowances or an unavailable worker slot.
    pub fn claim_replacing_gate_wait(
        &self,
        request: &GateReplacement<'_>,
        message: &str,
        opts: ClaimOpts,
    ) -> Result<Option<crate::worker::WorkerAttempt>> {
        use crate::gate::GateOutcome;
        use crate::waits::{GateEvidence, WaitPayload};
        use crate::wake::QUEUE_WAKE_ACTOR;

        let id = request.previous.issue_id.as_str();
        let refused = || {
            Error::new(
                Code::InvalidState,
                "waiting session or gate result changed; replacement refused",
            )
            .with_issue(id)
        };
        let local = crate::system::hostname();
        request.execution.require_current(self)?;
        if local.is_none()
            || request.execution.issue_id != *id
            || request.execution.owner.wait_id.as_deref() != Some(request.wait_id)
        {
            return Err(Error::new(
                Code::Busy,
                "the local waiting queue no longer owns the wake",
            )
            .with_issue(id));
        }
        request.execution.phase(self, "replacing", None)?;
        let (accepted, record) = self
            .current_gate_result(id, request.result_id)?
            .ok_or_else(refused)?;
        let WaitPayload::Gated { gate } = &accepted.payload else {
            return Err(refused());
        };
        let previous = self
            .session_claim(id)?
            .filter(|claim| {
                claim.matches_waiting_session(request.previous)
                    && claim.host.as_deref() == local
                    && claim
                        .terminal
                        .as_deref()
                        .is_some_and(|terminal| !terminal.trim().is_empty())
            })
            .ok_or_else(refused)?;
        if accepted.wait_id != request.wait_id
            || self.issue_revision(id)? != request.revision
            || accepted
                .original_claim
                .as_ref()
                .is_none_or(|claim| !previous.matches_waiting_session(claim))
            || opts.on_behalf_of.as_deref() != Some(QUEUE_WAKE_ACTOR)
            || opts.force
        {
            return Err(refused());
        }
        let run = self.run_record(previous.run_id.as_deref().ok_or_else(refused)?)?;
        if run.actor != previous.actor
            || run.issue_id != request.previous.issue_id
            || previous.authority_generation != Some(run.authority_generation)
            || !(run.phase == "waiting" || run.outcome.as_deref() == Some("session_ended"))
        {
            return Err(refused());
        }
        let issue = self.issue(id)?;
        let runner_summary;
        let (passed, outcome, summary) = match &record.evidence {
            GateEvidence::Observation { observation } => (
                match observation.outcome {
                    GateOutcome::NeedsAttention => false,
                    GateOutcome::Satisfied if gate.on_pass == OnPass::Wake => {
                        crate::receipt::validate(
                            observation,
                            &accepted,
                            gate,
                            &record.attempt_id,
                            &record.attestations,
                        )
                        .map_err(|error| Error::new(Code::InvalidState, error))?;
                        true
                    }
                    GateOutcome::Pending | GateOutcome::Satisfied => return Err(refused()),
                },
                Some(observation.outcome),
                observation.summary.as_str(),
            ),
            GateEvidence::RunnerError { error } => {
                runner_summary = format!("{}: {}", error.code, error.diagnostic.text);
                (false, None, runner_summary.as_str())
            }
        };
        if (passed && self.pass_wake_allowance(id, previous.id)?.0)
            || (!passed && issue.wake_count >= self.opts.max_wakes)
        {
            return Err(
                Error::new(Code::InvalidState, "automatic wake allowance exhausted").with_issue(id),
            );
        }
        let worker = self.require_replacement_capacity(&previous)?;
        let foreign_slot: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM worker_attempt WHERE issue = ?1
             AND phase <> 'ended' AND (run_id IS NOT ?2 OR worker IS NOT ?3))",
            params![id, run.id, run.worker],
            |row| row.get(0),
        )?;
        if foreign_slot {
            return Err(refused());
        }
        let cause = json!({
            "kind": "gate_result", "result": if passed { "pass_woken" } else { "failed" },
            "wait_id": accepted.wait_id, "wait_revision": accepted.revision,
            "result_id": record.result_id, "reason": accepted.pending_work,
            "previous_run": run.id,
            "outcome": outcome, "summary": summary,
        });
        let queue = Ctx {
            actor: Some(ActorId::parse(QUEUE_WAKE_ACTOR)?),
            ..*self
        };
        queue.ensure_actor(QUEUE_WAKE_ACTOR, None)?;
        // Retire the idle owner only if the new claim and reservation commit.
        queue.reopen(id, None)?;
        let claim = || {
            self.claim_with_lineage(
                id,
                opts,
                Some((&previous, issue.wake_count + u32::from(!passed), &cause)),
            )
        };
        let attempt = if let Some(name) = worker {
            Some(self.reserve_worker_with(&name, id, claim)?)
        } else {
            claim()?;
            None
        };
        let claim = self
            .active_claim(id)?
            .ok_or_else(|| Error::new(Code::Internal, "replacement claim vanished"))?
            .id;
        queue.note(id, message, None)?;
        queue.record_gate_disposition(
            id,
            request.result_id,
            "replacement_reserved",
            Some(claim),
            &format!("Inspect `trk show {id} --with notes,runs,claims` before retrying an interrupted launch."),
        )?;
        Ok(attempt)
    }

    /// Finalize the already consumed result without touching any newer claim.
    ///
    /// # Errors
    /// Fails if the original result, claim evidence or final disposition cannot be read or stored.
    pub fn record_gate_replacement(
        &self,
        result_id: &str,
        result: CheckResult,
        detail: &str,
    ) -> Result<bool> {
        let record = self.gate_result(result_id)?;
        let Some(disposition) = record.disposition else {
            return Ok(false);
        };
        if disposition["disposition"] != "replacement_reserved" {
            return Ok(false);
        }
        let id = &record
            .accepted
            .original_claim
            .as_ref()
            .ok_or_else(|| Error::new(Code::InvalidState, "reserved result lacks original claim"))?
            .issue_id;
        self.record_gate_disposition(
            id,
            result_id,
            result.as_str(),
            disposition["claim"].as_i64(),
            detail,
        )?;
        Ok(true)
    }

    /// Restore the original waiting session after it reports a direct human reply.
    /// The caller must serialize with gate execution. Restoration supersedes
    /// the wait in the write transaction; it neither applies a gate result nor
    /// delivers a message.
    ///
    /// # Errors
    /// Rejects disabled chat resume, ineligible waits or mismatched sessions.
    pub fn resume_chat(&self, id: &str, message: &str) -> Result<Claim> {
        self.chat_reply(id, message, false)?
            .ok_or_else(|| Error::new(Code::Busy, "worker has no free capacity"))
    }

    /// Accept an original-session chat report, even when it must wait for capacity.
    ///
    /// # Errors
    /// Rejects invalid chat reports and duplicate or stale authorizations.
    pub fn request_chat_resume(&self, id: &str, message: &str) -> Result<Option<Claim>> {
        self.chat_reply(id, message, true)
    }

    fn chat_reply(&self, id: &str, message: &str, queue: bool) -> Result<Option<Claim>> {
        let id = self.resolve_id(id)?;
        let mut issue = self.issue(&id)?;
        let hint = match issue.state {
            State::Open => {
                format!("ask the human to start a tracked replacement with `trk run {id}`")
            }
            State::Closed => format!(
                "ask the human to inspect `trk show {id}`; reopen and run a replacement only if there is new work"
            ),
            State::Claimed => format!(
                "inspect `trk show {id}` and coordinate with the current claimant; this is not a waiting session to resume"
            ),
            State::Waiting => format!(
                "ask the human to explicitly authorize resume with `trk resume {id} --message \"resume instructions\"`"
            ),
        };
        let refused = |message: &str| {
            Error::new(Code::NotPermitted, message)
                .with_issue(&id)
                .with_hint(&hint)
        };
        if !self.opts.chat_resume {
            return Err(refused(
                "session chat resume is disabled by the deprecated [wait] chat_resume = false setting",
            ));
        }
        if !self.actor()?.is_agent() {
            return Err(refused(
                "only the waiting agent session may report a human chat reply",
            ));
        }
        if issue.state != State::Waiting || self.active_claim(&id)?.is_some() {
            return Err(refused(
                "only an unclaimed waiting issue can resume from chat",
            ));
        }
        self.guard_publication(&id)?;
        let wait = self
            .accepted_wait(&id)?
            .ok_or_else(|| refused("only an accepted wait can resume from chat"))?;
        let actor = self.actor_str()?;
        let previous = self
            .session_claim(&id)?
            .filter(|c| {
                c.actor == actor
                    && c.release_reason.as_deref() == Some("waiting")
                    && c.released_at.is_some()
            })
            .ok_or_else(|| {
                Error::new(Code::NotPermitted, "only the original waiting session may resume from chat")
                    .with_issue(&id)
                    .with_hint(format!("inspect `trk show {id}` and coordinate with the current waiting session; do not resume another claimant"))
            })?;
        if message.trim().is_empty() {
            return Err(bad_args("resume needs a nonempty human chat message"));
        }
        if message.trim_start().starts_with("[trk-delivery ") {
            return Err(refused(
                "marked trk deliveries are not eligible human chat replies",
            ));
        }
        self.restore_run_generation(&previous)?;
        if queue {
            if self.resumption(&id)?.is_some() {
                return Err(Error::new(
                    Code::Busy,
                    "a continuation is already queued for this wait",
                ));
            }
            if self.defer(
                &previous,
                &crate::worker::Continuation::Chat {
                    message: message.into(),
                },
            )? {
                return Ok(None);
            }
        } else {
            self.require_capacity(&previous)?;
        }
        let authorization = self.note(
            &id,
            &format!("Session reported a human reply in chat:\n\n{message}"),
            None,
        )?;
        let cause = json!({
            "kind": "chat_reply", "event": authorization, "event_id": authorization,
            "wait_id": wait.wait_id,
            "wait_revision": self.issue_revision(&id)?, "actor": self.actor_str()?,
            "message": message, "reason": issue.waiting_reason,
        });
        issue.state = State::Claimed;
        Self::clear_waiting(&mut issue);
        self.save_issue(&issue)?;
        let claim = self.restore_waiting_claim(&id, &previous, &cause)?;
        self.event(
            Some(&id),
            "resume_chat",
            json!({"message": message, "resumed_from": previous.id, "claim": claim}),
        )?;
        self.active_claim(&id)?
            .map(Some)
            .ok_or_else(|| Error::new(Code::Internal, "restored claim vanished"))
    }

    fn resume_human_gate(&self, id: &str) -> Result<()> {
        if self.actor()?.is_agent() {
            return Err(Error::new(Code::NotPermitted, "only a human may authorize trk resume")
                .with_issue(id)
                .with_hint(format!("ask the human to run `trk resume {id} --message \"resume instructions\"`; the original waiting session may instead report a direct human chat reply with `trk resume {id} --chat-reply --message \"human reply\"` when enabled")));
        }
        Ok(())
    }

    /// Record delivery even if the session has already ended its new cycle.
    ///
    /// # Errors
    /// Fails if the delivery evidence cannot be recorded.
    pub fn resume_delivered(&self, id: &str, claim: i64) -> Result<()> {
        self.resume_human_gate(id)?;
        self.record_wait_delivery(id, claim, "delivered", "Human-authorized resume delivered.")?;
        self.event(
            Some(id),
            "note",
            json!({"body": format!("Human-authorized resume delivered to the original session (claim {claim})."),
                   "resume": {"result": "delivered", "claim": claim}}),
        )?;
        Ok(())
    }

    /// Compensate only the exact claim restored by this authorization.
    ///
    /// # Errors
    /// Fails if compensating the restored claim or recording its failure is unsuccessful.
    pub fn resume_failed(&self, id: &str, claim: i64, error: &str) -> Result<bool> {
        self.resume_human_gate(id)?;
        if self.restoration_cause(id, claim)?.is_some() {
            self.record_wait_delivery(id, claim, "failed", error)?;
        }
        let cause = self.restoration_cause(id, claim)?;
        let note = cause.as_ref().map(|cause| {
            Self::restoration_note(id, cause, "delivery of the resume instructions failed")
        });
        let reopened = self.restoration_failed(
            id,
            claim,
            note.as_deref(),
            json!({"resume_delivery_failed": true, "restoration_cause": cause}),
        )?;
        self.event(
            Some(id),
            "note",
            json!({
                "body": format!("Human-authorized resume delivery failed for claim {claim}: {error}. {}",
                    if reopened { "The restored claim has ended; the issue is open again." }
                    else { "The restored claim already changed; no replacement state was modified." }),
                "resume": {"result": "delivery_failed", "claim": claim, "error": error, "reopened": reopened}
            }),
        )?;
        Ok(reopened)
    }

    /// A lifecycle revision avoids ABA races, including a new wait on the same
    /// command within one clock tick. Notes do not invalidate a running condition.
    ///
    /// # Errors
    /// Fails if the issue revision cannot be read from history.
    pub fn issue_revision(&self, id: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT coalesce(max(seq), 0) FROM event WHERE issue_id = ?1
             AND op IN ('wait', 'claim', 'release', 'close', 'reopen', 'set')",
            [id],
            |r| r.get(0),
        )?)
    }

    /// Shared claim restoration for automatic gate wakes and human resume.
    fn restore_waiting_claim(&self, id: &str, previous: &Claim, cause: &Value) -> Result<i64> {
        // The guard and consumption share the restoration transaction. Pending
        // observations and failure wakes never spend a successful-pass allowance.
        let pass_wake_authorization = if cause["result"] == "pass_woken" {
            let (spent, authorization) = self.pass_wake_allowance(id, previous.id)?;
            if spent {
                return Err(Error::new(
                    Code::InvalidState,
                    "this session already consumed its successful pass wake",
                )
                .with_issue(id));
            }
            authorization
        } else {
            None
        };
        self.check_gc_overlap(previous.worktree.as_deref(), previous.terminal.as_deref())?;
        let generation = self.restore_run_generation(previous)?;
        let lease_until = self.lease_deadline(self.opts.agent_lease)?;
        // The v31 claim trigger rebinds the worker and assumes a confirmed
        // start. Preserve any outstanding launch across that same transaction.
        let pending: Option<String> = self
            .conn
            .query_row(
                "SELECT phase FROM worker_attempt WHERE claim = ?1 AND run_id = ?2
             AND phase IN ('reserved', 'launching')",
                params![previous.id, previous.run_id],
                |row| row.get(0),
            )
            .optional()?;
        self.conn.execute(
            "INSERT INTO claim
             (issue_id, actor, claimed_at, lease_until, worktree, host, agent, terminal, launcher, run_id, authority_generation)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![
                id,
                previous.actor,
                self.ts(),
                lease_until,
                previous.worktree,
                previous.host,
                previous.agent,
                previous.terminal,
                previous.launcher,
                previous.run_id,
                generation
            ],
        )?;
        let claim = self.conn.last_insert_rowid();
        if let Some(run_id) = &previous.run_id {
            if let Some(phase) = &pending {
                self.conn.execute(
                    "UPDATE worker_attempt SET phase = ?3 WHERE claim = ?1 AND run_id = ?2",
                    params![claim, run_id, phase],
                )?;
            }
            self.conn.execute(
                "UPDATE run SET current_claim = ?2, authority_generation = ?3, phase = ?4
                 WHERE id = ?1 AND ended_at IS NULL",
                params![
                    run_id,
                    claim,
                    generation,
                    pending.as_deref().unwrap_or("started")
                ],
            )?;
        }
        let mut payload = json!({
            "claim": claim, "claimant": previous.actor, "lease_until": lease_until,
            "worktree": previous.worktree, "host": previous.host, "agent": previous.agent,
            "terminal": previous.terminal, "from": "waiting", "by_gate": cause["kind"] == "gate_result",
            "resumed_from": previous.id,
            "run_id": previous.run_id, "authority_generation": generation,
            "restoration_cause": cause,
        });
        if let Some(launcher) = &previous.launcher {
            payload["launcher"] = json!(launcher);
        }
        if cause["result"] == "pass_woken" {
            payload["pass_woken"] = cause.clone();
        }
        if let Some(authorization) = cause["pass_wake_authorization"].as_i64() {
            payload["pass_wake_authorization"] = json!(authorization);
        }
        if let Some(authorization) = pass_wake_authorization {
            self.event(
                Some(id),
                "note",
                json!({
                    "body": "The session consumed its human-authorized successful pass wake.",
                    "pass_wake_authorization_consumed": {
                        "authorization_event": authorization, "claim": claim,
                        "previous_claim": previous.id, "cause": cause,
                    },
                }),
            )?;
        }
        self.event(Some(id), "claim", payload)?;
        Ok(claim)
    }

    /// The immediate restoration cause, never an ancestral session policy marker.
    ///
    /// # Errors
    /// Fails if the stored cause cannot be read or decoded.
    pub fn restoration_cause(&self, id: &str, claim: i64) -> Result<Option<Value>> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM event WHERE issue_id = ?1 AND op = 'claim'
             AND json_extract(payload, '$.claim') = ?2 ORDER BY seq DESC LIMIT 1",
                params![id, claim],
                |r| r.get(0),
            )
            .optional()?;
        let Some(payload) = payload else {
            return Ok(None);
        };
        let payload: Value = serde_json::from_str(&payload)
            .map_err(|e| Error::new(Code::Internal, format!("invalid claim metadata: {e}")))?;
        if payload["restoration_cause"].is_object() {
            return Ok(Some(payload["restoration_cause"].clone()));
        }
        Ok(None)
    }

    pub(crate) fn restoration_note(id: &str, cause: &Value, why: &str) -> String {
        let mut body = if cause["result"] == "pass_woken" {
            Self::pass_pending_note(cause, why)
        } else {
            let mut body = if cause["result"] == "failed" {
                format!(
                    "The automatic wake for the failed waiting gate could not be delivered or completed: {why}; the issue is open again. Follow-up work is still pending.\n"
                )
            } else {
                format!(
                    "The human-authorized resumed session could not complete: {why}; the issue is open again. Follow-up work is still pending.\n"
                )
            };
            if let Some(reason) = cause["reason"].as_str() {
                let _ = writeln!(body, "\nPending wait reason: {reason}");
            }
            if cause["kind"] == "gate_result" {
                if cause["outcome"].is_null() {
                    let _ = writeln!(
                        body,
                        "\nGate runner error:\n\n{}",
                        cause["summary"]
                            .as_str()
                            .unwrap_or("inspect the exact durable result")
                    );
                } else {
                    let _ = writeln!(
                        body,
                        "\nGate observation: {}\n\n{}",
                        cause["outcome"],
                        cause["summary"].as_str().unwrap_or_default()
                    );
                }
            }
            if let Some(message) = cause["message"].as_str() {
                let _ = writeln!(body, "\nResume instructions:\n\n{message}");
            }
            body
        };
        if let Some(event) = cause["event"].as_i64() {
            let _ = writeln!(body, "\nRestoration evidence: history event {event}.");
        }
        if let Some(result) = cause["result_id"].as_str() {
            let _ = writeln!(
                body,
                "\nExact wait evidence: {result} (wait {}).",
                cause["wait_id"]
            );
        }
        if let Some(cwd) = cause["cwd"].as_str() {
            let _ = writeln!(body, "\nDirectory: `{cwd}`");
        }
        let _ = writeln!(
            body,
            "\nReplacement: inspect `trk show {id} --json` and `trk log {id} --json`, then use `trk run {id} --json` to start a tracked replacement. Inspect and repair the evidence before explicitly choosing a new wait; the old condition is not automatically run."
        );
        body
    }

    /// Session policy follows claim lineage, not the mutable wait or gate name.
    /// A human authorization permits only the next successful pass restoration;
    /// its later claim marker makes the authorization spent atomically.
    fn pass_wake_allowance(&self, id: &str, claim: i64) -> Result<(bool, Option<i64>)> {
        let (last_pass, authorization): (Option<i64>, Option<i64>) = self.conn.query_row(
            "WITH RECURSIVE lineage(claim, same_session) AS (
               SELECT ?2, 1
               UNION
               SELECT coalesce(json_extract(e.payload, '$.resumed_from'), json_extract(e.payload, '$.replaced_from')),
                      l.same_session AND json_extract(e.payload, '$.replaced_from') IS NULL
               FROM event e JOIN lineage l ON json_extract(e.payload, '$.claim') = l.claim
               WHERE e.issue_id = ?1 AND e.op = 'claim'
                 AND (json_extract(e.payload, '$.resumed_from') IS NOT NULL
                      OR json_extract(e.payload, '$.replaced_from') IS NOT NULL)
             )
             SELECT max(CASE WHEN json_type(e.payload, '$.pass_woken') = 'object'
                             THEN e.seq END),
                    max(CASE WHEN l.same_session THEN json_extract(e.payload, '$.pass_wake_authorization') END)
             FROM event e JOIN lineage l ON json_extract(e.payload, '$.claim') = l.claim
             WHERE e.issue_id = ?1 AND e.op = 'claim'",
            params![id, claim],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let authorization = authorization.filter(|seq| last_pass.is_none_or(|pass| *seq > pass));
        Ok((
            last_pass.is_some() && authorization.is_none(),
            authorization,
        ))
    }

    pub(crate) fn pass_pending_note(pending: &Value, why: &str) -> String {
        let mut body = format!(
            "The waiting gate passed, but its automatic continuation could not complete: {why}; the issue is open again. Follow-up work is still pending.\n",
        );
        if let Some(reason) = pending["reason"].as_str() {
            let _ = writeln!(body, "\nPending wait reason: {reason}");
        }
        body
    }

    // ------------------------------------------------------------------
    // The waiting queue
    // ------------------------------------------------------------------

    /// Waiting issues with a named gate, in queue order: priority, then due time.
    /// `all` ignores the due time for selection, not the handler's replay policy.
    ///
    /// # Errors
    /// Fails if queued issue rows cannot be queried or decoded.
    pub fn check_queue(&self, all: bool) -> Result<Vec<Issue>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {ISSUE_COLS} FROM issue i
             WHERE {} AND (?1 OR i.next_check_at IS NULL OR i.next_check_at COLLATE trk_timestamp <= ?2)
             ORDER BY i.priority, i.next_check_at COLLATE trk_timestamp, i.id",
            crate::query::CHECKABLE
        ))?;
        let v = st
            .query_map(params![all, self.now.to_string()], row_to_issue)?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// Time until the earliest named gate, without loading the issue queue.
    /// Manual and parked graph waits have no deadline.
    ///
    /// # Errors
    /// Fails if the next scheduled check cannot be read.
    pub fn check_delay(&self) -> Result<Option<std::time::Duration>> {
        let next: Option<Option<String>> = self
            .conn
            .prepare_cached(&format!(
                "SELECT i.next_check_at FROM issue i WHERE {}
                 ORDER BY i.next_check_at COLLATE trk_timestamp LIMIT 1",
                crate::query::CHECKABLE
            ))?
            .query_row([], |row| row.get(0))
            .optional()?;
        match next {
            None => Ok(None),
            Some(None) => Ok(Some(std::time::Duration::ZERO)),
            Some(Some(next)) => {
                let next: jiff::Timestamp = next.parse().map_err(|e| {
                    Error::new(Code::Internal, format!("invalid gate deadline: {e}"))
                })?;
                Ok(Some(
                    std::time::Duration::try_from(next.duration_since(self.now))
                        .unwrap_or_default(),
                ))
            }
        }
    }

    /// Register a watcher independently of the queue coordinator lock.
    /// Preserve its start time across exec, but not across proven PID reuse.
    ///
    /// # Errors
    /// Rejects conflicting live owners or failure to persist the new registration.
    pub fn check_watch_register(&self, pid: i64, host: Option<&str>) -> Result<()> {
        let host = host.unwrap_or("");
        let now = jiff::Timestamp::now();
        let previous = self
            .conn
            .query_row(
                "SELECT pid, host, started_at, heartbeat_at, pause_seconds,
                        last_pass_started_at, last_pass_finished_at, next_pass_at
                 FROM check_watch WHERE pid = ?1 AND host = ?2",
                params![pid, host],
                CheckWatch::from_row,
            )
            .optional()?;
        let preserve = previous.is_some_and(|watch| {
            // Exec can outlast expiry without changing local process identity.
            if watch.local() {
                crate::system::process_started_before(pid, &watch.started_at)
            } else {
                watch.fresh(now)
            }
        });
        // Do not delete other expired rows: a paused watcher must be able to
        // resume heartbeats after another watcher has registered.
        let now = now.to_string();
        self.conn.execute(
            "INSERT INTO check_watch (pid, host, started_at, heartbeat_at)
             VALUES (?1, ?2, ?3, ?3)
             ON CONFLICT (pid, host) DO UPDATE SET
               started_at = CASE WHEN ?4 THEN check_watch.started_at ELSE excluded.started_at END,
               heartbeat_at = excluded.heartbeat_at,
               pause_seconds = NULL, last_pass_started_at = NULL,
               last_pass_finished_at = NULL, next_pass_at = NULL,
               current_issue_id = NULL, current_started_at = NULL",
            params![pid, host, now, preserve],
        )?;
        self.recover_blockers()
    }

    /// Read a watch's original registration time, including across exec.
    ///
    /// # Errors
    /// Fails if the exact registration is absent or unreadable.
    pub fn check_watch_started(&self, pid: i64, host: Option<&str>) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT started_at FROM check_watch WHERE pid = ?1 AND host = ?2",
            params![pid, host.unwrap_or("")],
            |row| row.get(0),
        )?)
    }

    /// Refresh only this registered watcher, using physical rather than issue time.
    ///
    /// # Errors
    /// Fails if the watcher heartbeat cannot be written.
    pub fn check_watch_heartbeat(&self, pid: i64, host: Option<&str>) -> Result<()> {
        self.conn.execute(
            "UPDATE check_watch SET heartbeat_at = ?3 WHERE pid = ?1 AND host = ?2",
            params![pid, host.unwrap_or(""), jiff::Timestamp::now().to_string()],
        )?;
        Ok(())
    }

    /// Publish cadence using physical time, independently of issue clocks.
    ///
    /// # Errors
    /// Fails if the watcher pause cannot be recorded.
    pub fn check_watch_pause(
        &self,
        pid: i64,
        host: Option<&str>,
        pause_seconds: i64,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE check_watch SET pause_seconds = ?3 WHERE pid = ?1 AND host = ?2",
            params![pid, host.unwrap_or(""), pause_seconds],
        )?;
        Ok(())
    }

    /// A pass starts immediately; its successor is scheduled after it finishes.
    ///
    /// # Errors
    /// Fails if pass timing cannot be loaded or updated.
    pub fn check_watch_pass(&self, pid: i64, host: Option<&str>, finished: bool) -> Result<()> {
        let now = jiff::Timestamp::now();
        if finished {
            let pause = self.conn.query_row(
                "SELECT pause_seconds FROM check_watch WHERE pid = ?1 AND host = ?2",
                params![pid, host.unwrap_or("")],
                |r| r.get::<_, i64>(0),
            )?;
            let next = now
                .checked_add(jiff::SignedDuration::from_secs(pause))
                .map_err(|_| Error::new(Code::InvalidField, "watch pause overflows"))?;
            self.conn.execute(
                "UPDATE check_watch SET last_pass_finished_at = ?3,
                    next_pass_at = ?4 WHERE pid = ?1 AND host = ?2",
                params![pid, host.unwrap_or(""), now.to_string(), next.to_string()],
            )?;
        } else {
            self.conn.execute(
                "UPDATE check_watch SET last_pass_started_at = ?3, next_pass_at = NULL
                 WHERE pid = ?1 AND host = ?2",
                params![pid, host.unwrap_or(""), now.to_string()],
            )?;
        }
        Ok(())
    }

    /// Update the announced pass when deadline-aware polling advances it.
    ///
    /// # Errors
    /// Fails if the next pass time cannot be persisted.
    pub fn check_watch_next_pass(
        &self,
        pid: i64,
        host: Option<&str>,
        next: jiff::Timestamp,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE check_watch SET next_pass_at = ?3 WHERE pid = ?1 AND host = ?2",
            params![pid, host.unwrap_or(""), next.to_string()],
        )?;
        Ok(())
    }

    /// Publish the current condition for both one-shot runners and their watcher.
    ///
    /// # Errors
    /// Fails if the current lock activity cannot be recorded.
    pub fn check_lock_current(
        &self,
        pid: i64,
        host: Option<&str>,
        issue_id: Option<&str>,
        timeout_seconds: i64,
    ) -> Result<()> {
        let started = issue_id.map(|_| jiff::Timestamp::now().to_string());
        let changed = self.conn.execute(
            "UPDATE check_lock SET current_issue_id = ?3, current_started_at = ?4,
                 timeout_seconds = ?5 WHERE id = 1 AND pid = ?1 AND host IS ?2",
            params![pid, host, issue_id, started, timeout_seconds],
        )?;
        if changed != 0 {
            self.conn.execute(
                "UPDATE check_watch SET current_issue_id = ?3, current_started_at = ?4
                 WHERE pid = ?1 AND host = ?2",
                params![pid, host.unwrap_or(""), issue_id, started],
            )?;
        }
        Ok(())
    }

    /// Remove only this watcher; the queue lock and other watchers are untouched.
    ///
    /// # Errors
    /// Fails if the matching watcher registration cannot be removed.
    pub fn check_watch_release(&self, pid: i64, host: Option<&str>) -> Result<()> {
        self.conn.execute(
            "DELETE FROM check_watch WHERE pid = ?1 AND host = ?2",
            params![pid, host.unwrap_or("")],
        )?;
        Ok(())
    }

    fn check_watches(&self) -> Result<Vec<CheckWatch>> {
        let mut st = self.conn.prepare(
            "SELECT pid, host, started_at, heartbeat_at, pause_seconds,
                        last_pass_started_at, last_pass_finished_at, next_pass_at FROM check_watch",
        )?;
        Ok(st
            .query_map([], CheckWatch::from_row)?
            .collect::<std::result::Result<_, _>>()?)
    }

    pub(crate) fn check_watch_live(&self) -> Result<Vec<CheckWatch>> {
        let now = jiff::Timestamp::now();
        let mut watches = self.check_watches()?;
        watches.retain(|watch| watch.live(now));
        Ok(watches)
    }

    /// The runner pid, host, start time and active subprocess group, if any.
    /// The lock must remain held until both the runner and its subprocess group are gone.
    ///
    /// # Errors
    /// Fails if the lock row cannot be queried or decoded.
    pub fn check_lock(&self) -> Result<Option<CheckLock>> {
        Ok(self
            .conn
            .query_row(
                "SELECT pid, host, started_at, pgid FROM check_lock WHERE id = 1",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()?)
    }

    /// Take the waiting queue lock, replacing its holder and clearing its subprocess group.
    /// The caller must first establish that the old holder and group are gone.
    ///
    /// # Errors
    /// Fails if the new holder cannot be recorded.
    pub fn check_lock_take(&self, pid: i64, host: Option<&str>) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO check_lock (id, pid, host, started_at) VALUES (1, ?1, ?2, ?3)",
            // Lock identity uses physical time, never the issue/test clock.
            params![pid, host, jiff::Timestamp::now().to_string()],
        )?;
        Ok(())
    }

    /// Set or clear the subprocess group only if `pid` still owns the lock.
    ///
    /// # Errors
    /// Fails if the process group update cannot be written.
    pub fn check_lock_group(&self, pid: i64, group: Option<i64>) -> Result<()> {
        self.conn.execute(
            "UPDATE check_lock SET pgid = ?1 WHERE id = 1 AND pid = ?2",
            params![group, pid],
        )?;
        Ok(())
    }

    /// Unlock only for the matching holder, after its subprocess group is gone.
    ///
    /// # Errors
    /// Fails if the matching lock cannot be removed.
    pub fn check_lock_release(&self, pid: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM check_lock WHERE id = 1 AND pid = ?1", [pid])?;
        Ok(())
    }

    /// Human recovery after inspecting the holder outside the write transaction.
    /// Refuse a changed holder rather than clearing a newly acquired lock.
    ///
    /// # Errors
    /// Rejects nonhuman actors and a holder that changed since inspection.
    pub fn check_lock_unlock(&self, expected: Option<&CheckLock>) -> Result<bool> {
        if self.actor()?.is_agent() {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human may unlock the waiting queue",
            )
            .with_hint("ask the human to inspect the holder and run `trk queue --unlock`"));
        }
        let holder = self.check_lock()?;
        if holder.as_ref() != expected {
            return Err(Error::new(
                Code::InvalidState,
                "waiting queue holder changed; inspect it and retry",
            ));
        }
        let Some((pid, host, started, group)) = holder else {
            return Ok(false);
        };
        self.event(
            None,
            "note",
            json!({
                "body": format!("Human unlocked the waiting queue (pid {pid}, host {host:?}, since {started}, pgid {group:?})."),
                "queue_unlock": {"pid": pid, "host": host, "started_at": started, "pgid": group},
            }),
        )?;
        self.check_lock_release(pid)?;
        Ok(true)
    }

    /// Reserve a still-closed lifecycle while the queue runner removes resources.
    /// Callers must check age and completion eligibility before reserving.
    ///
    /// # Errors
    /// Fails if ownership cannot be checked or the reservation cannot be written.
    pub fn gc_reserve(&self, id: &str, revision: i64, pid: i64) -> Result<bool> {
        let eligible: bool = self.conn.query_row(
            "SELECT EXISTS (
               SELECT 1 FROM issue i JOIN check_lock l ON l.id = 1
               WHERE i.id = ?1 AND l.pid = ?2 AND i.state = 'closed'
                 AND i.waiting_reason IS NULL
                 AND NOT EXISTS (SELECT 1 FROM claim c
                                 WHERE c.issue_id = i.id AND c.released_at IS NULL)
                 AND NOT EXISTS (SELECT 1 FROM run r
                                 WHERE r.issue_id = i.id AND r.ended_at IS NULL)
                 AND NOT EXISTS (SELECT 1 FROM worker_attempt a
                                 WHERE a.issue = i.id AND a.phase <> 'ended')
                 AND l.current_issue_id IS NOT i.id
             )",
            params![id, pid],
            |r| r.get(0),
        )?;
        if !eligible || self.issue_revision(id)? != revision {
            return Ok(false);
        }
        let reserved = self.conn.execute(
            "INSERT OR IGNORE INTO gc_reservation (issue_id, lock_id) VALUES (?1, 1)",
            [id],
        )? == 1;
        if reserved {
            // Explicit GC may re-inspect completed issues. A failed or crashed
            // retry must not leave the old completion hiding remaining work.
            self.conn.execute(
                "UPDATE issue SET gc_collected_at = NULL WHERE id = ?1",
                [id],
            )?;
        }
        Ok(reserved)
    }

    /// Finish only the reservation still owned by this queue runner.
    ///
    /// # Errors
    /// Fails if the reservation cannot be released or collection recorded.
    pub fn gc_finish(&self, id: &str, pid: i64, collected: bool) -> Result<bool> {
        let owned: bool = self.conn.query_row(
            "SELECT EXISTS (
               SELECT 1 FROM gc_reservation r JOIN check_lock l ON l.id = r.lock_id
               WHERE r.issue_id = ?1 AND l.pid = ?2
             )",
            params![id, pid],
            |r| r.get(0),
        )?;
        if !owned {
            return Ok(false);
        }
        if collected {
            self.conn.execute(
                "UPDATE issue SET gc_collected_at = ?1 WHERE id = ?2",
                params![self.ts(), id],
            )?;
            self.conn.execute(
                "UPDATE run SET resources_collected_at = ?1
                 WHERE issue_id = ?2 AND ended_at IS NOT NULL AND resources_collected_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.run_id = run.id)",
                params![self.ts(), id],
            )?;
        }
        self.conn
            .execute("DELETE FROM gc_reservation WHERE issue_id = ?1", [id])?;
        Ok(true)
    }

    /// Reopen after delivery to a restored session failed, but only while that
    /// exact claim is still active. A session that moved on must not be changed.
    ///
    /// # Errors
    /// Fails if the claim or its restoration evidence cannot be read or updated.
    pub fn check_wake_failed(&self, id: &str, claim_id: i64) -> Result<bool> {
        let Some(cause) = self.restoration_cause(id, claim_id)? else {
            return Ok(false);
        };
        self.record_wait_delivery(id, claim_id, "failed", "automatic wake delivery failed")?;
        let note = Self::restoration_note(id, &cause, "automatic wake delivery failed");
        self.restoration_failed(
            id,
            claim_id,
            Some(&note),
            json!({"gate_wake_failed": true,
                "passed": cause["result"] == "pass_woken",
                "restoration_cause": cause}),
        )
    }

    fn restoration_failed(
        &self,
        id: &str,
        claim_id: i64,
        note: Option<&str>,
        extra: Value,
    ) -> Result<bool> {
        let mut issue = self.issue(id)?;
        if issue.state != State::Claimed {
            return Ok(false);
        }
        let Some(claim) = self.active_claim(id)?.filter(|c| c.id == claim_id) else {
            return Ok(false);
        };
        if let Some(note) = note {
            self.note(id, note, None)?;
        }
        self.to_open(&mut issue, &claim, extra)?;
        Ok(true)
    }

    // ------------------------------------------------------------------
    // Notes
    // ------------------------------------------------------------------

    ///
    /// # Errors
    /// Rejects invalid text or amendments and propagates event storage errors.
    pub fn note(&self, id: &str, body: &str, amends: Option<i64>) -> Result<i64> {
        let id = self.resolve_id(id)?;
        if body.trim().is_empty() {
            return Err(bad_args("a note needs text"));
        }
        if let Some(seq) = amends {
            let ok: Option<String> = self
                .conn
                .query_row(
                    "SELECT issue_id FROM event WHERE seq = ?1 AND op = 'note'",
                    [seq],
                    |r| r.get(0),
                )
                .optional()?;
            if ok.as_deref() != Some(id.as_str()) {
                return Err(bad_args(format!(
                    "--amends {seq}: no note with that seq on {id}"
                )));
            }
        }
        let mut payload = json!({"body": body});
        if let Some(a) = amends {
            payload["amends"] = json!(a);
        }
        let seq = self.event(Some(&id), "note", payload)?;
        self.conn.execute(
            "UPDATE issue SET updated_at = ?2 WHERE id = ?1",
            params![id, self.ts()],
        )?;
        self.touch_lease(&id)?;
        Ok(seq)
    }

    // ------------------------------------------------------------------
    // Blockers: `blocker` blocks `blocked`
    // ------------------------------------------------------------------

    /// Both endpoints have already been resolved in this transaction.
    pub(crate) fn dep_insert(&self, blocker: &str, dependent: &str) -> Result<bool> {
        if blocker == dependent {
            return Err(Error::new(Code::Cycle, "an issue cannot block itself"));
        }
        let exists: bool = self
            .conn
            .query_row(
                "SELECT 1 FROM dep WHERE src = ?1 AND dst = ?2",
                params![blocker, dependent],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if exists {
            return Ok(false);
        }
        // Refused if the blocker is already reachable from the blocked issue.
        let cyc: bool = self
            .conn
            .query_row(
                "WITH RECURSIVE reach(id) AS (
                   SELECT ?2
                   UNION
                   SELECT d.dst FROM dep d JOIN reach r ON d.src = r.id
                 )
                 SELECT 1 FROM reach WHERE id = ?1 LIMIT 1",
                params![blocker, dependent],
                |_| Ok(true),
            )
            .optional()?
            .unwrap_or(false);
        if cyc {
            return Err(Error::new(
                Code::Cycle,
                format!("{blocker} blocks {dependent} would create a cycle"),
            ));
        }
        self.conn.execute(
            "INSERT INTO dep (src, dst, created_by, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![blocker, dependent, self.actor_str()?, self.ts()],
        )?;
        let p = json!({"blocker": blocker, "blocked": dependent});
        self.event(Some(blocker), "dep_add", p.clone())?;
        self.event(Some(dependent), "dep_add", p)?;
        self.refresh_blockers(dependent)?;
        self.conn.execute(
            "UPDATE issue SET updated_at = ?3 WHERE id IN (?1, ?2)",
            params![blocker, dependent, self.ts()],
        )?;
        Ok(true)
    }

    /// `blocker` blocks `blocked`. Returns false when the edge already existed.
    ///
    /// # Errors
    /// Rejects missing endpoints, self-dependencies and cycles.
    pub fn dep_add(&self, blocker: &str, dependent: &str) -> Result<bool> {
        let blocker = self.resolve_id(blocker)?;
        let dependent = self.resolve_id(dependent)?;
        let added = self.dep_insert(&blocker, &dependent)?;
        self.touch_lease(&blocker)?;
        self.touch_lease(&dependent)?;
        Ok(added)
    }

    ///
    /// # Errors
    /// Rejects unknown issues and nonexistent edges.
    pub fn dep_rm(&self, blocker: &str, dependent: &str) -> Result<()> {
        let blocker = self.resolve_id(blocker)?;
        let dependent = self.resolve_id(dependent)?;
        let n = self.conn.execute(
            "DELETE FROM dep WHERE src = ?1 AND dst = ?2",
            params![blocker, dependent],
        )?;
        if n == 0 {
            return Err(Error::new(
                Code::NotFound,
                format!("{blocker} does not block {dependent}"),
            ));
        }
        let p = json!({"blocker": blocker, "blocked": dependent});
        self.event(Some(&blocker), "dep_rm", p.clone())?;
        self.event(Some(&dependent), "dep_rm", p)?;
        self.refresh_blockers(&dependent)?;
        self.conn.execute(
            "UPDATE issue SET updated_at = ?3 WHERE id IN (?1, ?2)",
            params![blocker, dependent, self.ts()],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------------
    // Links
    // ------------------------------------------------------------------

    /// Attach `url` to the issue, or change its label. Returns false when
    /// nothing changed.
    ///
    /// # Errors
    /// Rejects unknown issues, invalid URLs and invalid labels.
    pub fn link_add(&self, id: &str, url: &str, label: Option<&str>) -> Result<bool> {
        let id = self.resolve_id(id)?;
        let link = Link {
            url: check_link_url(url)?,
            label: check_link_label(label)?,
        };
        let old = self.links(&id)?.into_iter().find(|l| l.url == link.url);
        if old.as_ref() == Some(&link) {
            return Ok(false);
        }
        self.conn.execute(
            "INSERT INTO link (issue_id, url, label, created_by, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT (issue_id, url) DO UPDATE SET label = excluded.label",
            params![id, link.url, link.label, self.actor_str()?, self.ts()],
        )?;
        self.link_event(&id, old.as_ref(), Some(&link))?;
        Ok(true)
    }

    ///
    /// # Errors
    /// Fails when the issue or the specified link does not exist.
    pub fn link_rm(&self, id: &str, url: &str) -> Result<()> {
        let id = self.resolve_id(id)?;
        let url = url.trim();
        let old = self
            .links(&id)?
            .into_iter()
            .find(|l| l.url == url)
            .ok_or_else(|| Error::new(Code::NotFound, format!("{id} has no link {url}")))?;
        self.conn.execute(
            "DELETE FROM link WHERE issue_id = ?1 AND url = ?2",
            params![id, url],
        )?;
        self.link_event(&id, Some(&old), None)
    }

    /// Links change through `set` events, like the authored fields.
    fn link_event(&self, id: &str, from: Option<&Link>, to: Option<&Link>) -> Result<()> {
        let show = |l: Option<&Link>| {
            l.map(|l| match &l.label {
                Some(label) => format!("{label} {}", l.url),
                None => l.url.clone(),
            })
        };
        self.event(
            Some(id),
            "set",
            json!({"changes": {"link": {"from": show(from), "to": show(to)}}}),
        )?;
        self.conn.execute(
            "UPDATE issue SET updated_at = ?2 WHERE id = ?1",
            params![id, self.ts()],
        )?;
        self.touch_lease(id)
    }
}

/// Links are opened from the dashboard, so only web addresses are accepted.
fn check_link_url(url: &str) -> Result<String> {
    let url = url.trim();
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"));
    if rest.is_none_or(str::is_empty) || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(
            Error::new(Code::InvalidField, format!("'{url}' is not an http(s) URL"))
                .with_hint("give a full address such as https://example.com/pull/12"),
        );
    }
    Ok(url.to_string())
}

fn check_link_label(label: Option<&str>) -> Result<Option<String>> {
    let Some(label) = label.map(str::trim).filter(|l| !l.is_empty()) else {
        return Ok(None);
    };
    if label.chars().count() > LINK_LABEL_MAX || label.chars().any(char::is_control) {
        return Err(Error::new(
            Code::InvalidField,
            format!("a link label is one line of at most {LINK_LABEL_MAX} characters"),
        ));
    }
    Ok(Some(label.to_string()))
}

impl Ctx<'_> {
    pub(crate) fn current_gate_result(
        &self,
        id: &str,
        result_id: &str,
    ) -> Result<Option<(crate::waits::AcceptedWait, crate::waits::GateResultRecord)>> {
        let Some(accepted) = self.accepted_wait(id)? else {
            return Ok(None);
        };
        let crate::waits::WaitPayload::Gated { gate } = &accepted.payload else {
            return Ok(None);
        };
        let Some(record) = self.latest_gate_result(&accepted.wait_id)? else {
            return Ok(None);
        };
        if self.active_claim(id)?.is_some()
            || record.result_id != result_id
            || record.disposition.is_some()
            || record.accepted.revision != accepted.revision
            || record.accepted.repository != accepted.repository
        {
            return Ok(None);
        }
        // Re-read under the same IMMEDIATE transaction that restores the
        // original claim or reserves a replacement, even after a long deferral.
        if gate.observes_blockers()
            && let crate::waits::GateEvidence::Observation { observation } = &record.evidence
            && self
                .blocker_observation(id, self.issue(id)?.blocker_mode)?
                .outcome
                != observation.outcome
        {
            self.refresh_blockers(id)?;
            return Ok(None);
        }
        Ok(Some((accepted, record)))
    }

    /// Apply an exact gate result. Completion additionally requires the durable
    /// independent capability evidence captured by the trusted runner.
    /// Session liveness is established by the runner before supplying a claim.
    ///
    /// # Errors
    /// Rejects invalid receipts, schedule overflow or failed session restoration.
    pub fn restore_gate_result(
        &self,
        id: &str,
        result_id: &str,
        resume_claim: Option<i64>,
    ) -> Result<CheckResult> {
        use crate::gate::GateOutcome;
        use crate::waits::{GateEvidence, WaitPayload};
        let Some((accepted, record)) = self.current_gate_result(id, result_id)? else {
            return Ok(CheckResult::Skipped);
        };
        let WaitPayload::Gated { gate } = &accepted.payload else {
            return Ok(CheckResult::Skipped);
        };
        let runner_summary;
        let (outcome, summary) = match &record.evidence {
            GateEvidence::Observation { observation } => {
                (Some(observation.outcome), observation.summary.as_str())
            }
            GateEvidence::RunnerError { error } => {
                runner_summary = format!("{}: {}", error.code, error.diagnostic.text);
                (None, runner_summary.as_str())
            }
        };
        let mut issue = self.issue(id)?;
        if outcome == Some(GateOutcome::Pending) {
            let next = if let Some(deadline) = &gate.schedule.deadline
                && let Ok(instant) = deadline.parse::<jiff::Timestamp>()
                && (instant > self.now
                    || (accepted.obligations["schedule"]["repeat"] == false
                        && record
                            .started_at
                            .parse::<jiff::Timestamp>()
                            .is_ok_and(|started| started < instant)))
            {
                if accepted.obligations["schedule"]["repeat"] == false {
                    deadline.clone()
                } else {
                    let interval = self
                        .now
                        .checked_add(jiff::SignedDuration::from_secs(
                            gate.schedule.interval_seconds,
                        ))
                        .map_err(|_| Error::new(Code::InvalidField, "gate schedule overflows"))?;
                    interval.min(instant).to_string()
                }
            } else {
                fmt_ts(
                    self.now
                        .checked_add(jiff::SignedDuration::from_secs(
                            gate.schedule.interval_seconds,
                        ))
                        .map_err(|_| Error::new(Code::InvalidField, "gate schedule overflows"))?,
                )
            };
            self.conn.execute(
                "UPDATE issue SET last_check_at = ?2, next_check_at = ?3 WHERE id = ?1",
                params![id, record.last_checked_at, next],
            )?;
            self.record_gate_disposition(id, result_id, "retry", None, "")?;
            return Ok(CheckResult::Retry);
        }
        let passed = outcome == Some(GateOutcome::Satisfied);
        if passed {
            if let GateEvidence::Observation { observation } = &record.evidence {
                crate::receipt::validate(
                    observation,
                    &accepted,
                    gate,
                    &record.attempt_id,
                    &record.attestations,
                )
                .map_err(|error| Error::new(Code::InvalidState, error))?;
            }
            if gate.on_pass != OnPass::Wake {
                issue.state = State::Closed;
                issue.close_reason = Some("done".into());
                issue.closed_at = Some(self.ts());
                Self::clear_waiting(&mut issue);
                self.save_issue(&issue)?;
                self.record_gate_disposition(id, result_id, "passed", None, "")?;
                self.event(
                    Some(id),
                    "close",
                    json!({
                        "from":"waiting", "reason":"done", "by_gate":true,
                        "result_id":result_id, "wait_id":accepted.wait_id,
                    }),
                )?;
                self.refresh_dependents(id)?;
                return Ok(CheckResult::Passed);
            }
        }
        let capped = !passed && issue.wake_count >= self.opts.max_wakes;
        let previous = match resume_claim.filter(|_| !capped) {
            Some(claim) => self.session_claim(id)?.filter(|previous| {
                previous.id == claim
                    && accepted
                        .original_claim
                        .as_ref()
                        .is_some_and(|c| previous.matches_waiting_session(c))
            }),
            None => None,
        };
        let previous = match previous {
            Some(claim) if self.run_claim_current(&claim)? => Some(claim),
            _ => None,
        };
        if let Some(previous) = &previous
            && self.defer(
                previous,
                &crate::worker::Continuation::Gate {
                    result_id: result_id.into(),
                },
            )?
        {
            return Ok(CheckResult::Deferred);
        }
        let cause = json!({
            "kind": "gate_result", "wait_id": record.wait_id, "result_id": result_id,
            "wait_revision": accepted.revision, "result": if passed { "pass_woken" } else { "failed" },
            "reason": accepted.pending_work, "outcome": outcome, "summary": summary,
        });
        issue.state = if previous.is_some() {
            State::Claimed
        } else {
            State::Open
        };
        if previous.is_some() && !passed {
            issue.wake_count += 1;
        }
        Self::clear_waiting(&mut issue);
        self.save_issue(&issue)?;
        let result = if let Some(previous) = previous {
            let claim = self.restore_waiting_claim(id, &previous, &cause)?;
            if passed {
                CheckResult::PassWoken { claim }
            } else {
                CheckResult::Woken { claim }
            }
        } else {
            self.event(
                Some(id),
                "reopen",
                json!({"from": "waiting", "cause": cause}),
            )?;
            self.note(
                id,
                &Self::restoration_note(
                    id,
                    &cause,
                    if capped {
                        "failure wake budget exhausted"
                    } else {
                        "original session unavailable"
                    },
                ),
                None,
            )?;
            if passed {
                CheckResult::PassReopened
            } else {
                CheckResult::Failed
            }
        };
        let claim = match result {
            CheckResult::Woken { claim } | CheckResult::PassWoken { claim } => Some(claim),
            _ => None,
        };
        self.record_gate_disposition(id, result_id, result.as_str(), claim, "")?;
        Ok(result)
    }
}

#[cfg(test)]
mod id_tests {
    use super::*;
    use crate::{Store, StoreOpts};

    #[test]
    fn lease_overflow_rolls_back_and_large_durations_saturate_in_sqlite() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        let id = store
            .write("human:test", false, |c| {
                let id = c.create(NewIssue {
                    title: "Bounds".into(),
                    ..NewIssue::default()
                })?;
                c.check_run_record(
                    &id,
                    CheckResult::Retry,
                    &CheckRun::default(),
                    u64::MAX,
                    None,
                )?;
                Ok(id)
            })
            .unwrap();
        let elapsed: i64 = store
            .conn()
            .query_row(
                "SELECT duration_ms FROM check_run WHERE issue_id=?1",
                [&id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(elapsed, i64::MAX);
        store.opts.now = Some(jiff::Timestamp::MAX);
        let error = store
            .write("agent:test:1", false, |c| {
                c.claim(&id, ClaimOpts::default())
            })
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        assert_eq!(
            store.read(None, |c| c.issue(&id)).unwrap().state,
            State::Open
        );
    }

    #[test]
    fn repository_allocation_collides_only_on_the_full_id() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        store
            .write("human:test@example.com", false, |c| {
                let checkout = |root: &str| crate::repository::Checkout {
                    primary_root: root.into(),
                    git_common_dir: format!("{root}/.git"),
                    git_identity: root.into(),
                };
                let create = |repository| {
                    c.create_with_candidates(
                        NewIssue {
                            title: "New work".into(),
                            repository,
                            ..Default::default()
                        },
                        |len, id| id.extend(std::iter::repeat_n('0', len)),
                    )
                };
                let first = checkout("/a/BackendService");
                let second = checkout("/b/BackendService");
                assert_eq!(create(None)?, "00000");
                assert_eq!(create(Some(first))?, "bs-00000");
                assert_eq!(create(Some(second))?, "bs-000000");
                assert_eq!(create(Some(checkout("/c/trk")))?, "trk-00000");
                assert_eq!(c.issue("bs-00000")?.id, "bs-00000");
                assert_ne!(
                    c.issue("bs-00000")?.repository_id,
                    c.issue("bs-000000")?.repository_id
                );
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn creation_retries_exact_collisions_and_increases_length() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
        store
            .write("human:test@example.com", false, |c| {
                let issue = |title: &str| NewIssue {
                    title: title.into(),
                    ..Default::default()
                };
                let first = c.create(NewIssue {
                    id: Some("00000".into()),
                    ..issue("Original")
                })?;
                let mut retry = ["00000", "00001"].into_iter();
                let second = c.create_with_candidates(issue("Retried"), |len, id| {
                    assert_eq!(len, 5);
                    id.push_str(retry.next().unwrap());
                })?;
                assert_eq!(second, "00001");
                let mut lengths = Vec::new();
                let third = c.create_with_candidates(issue("Lengthened"), |len, id| {
                    lengths.push(len);
                    id.extend(std::iter::repeat_n('0', len));
                })?;
                assert_eq!(lengths, [5, 5, 5, 5, 5, 5, 5, 5, 6]);
                assert_eq!(third, "000000");
                assert_eq!(c.issue(&first)?.title, "Original");
                assert_eq!(c.issue(&third)?.title, "Lengthened");
                Ok(())
            })
            .unwrap();
    }
}
