//! Read models: the issue object of `show --json`, derived state, list,
//! timeline and active or waiting agent runs. `derived` is computed here, never stored.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::error::Result;
use crate::model::{Claim, Edge, Event, Issue, State};
use crate::query;
use crate::store::{CLAIM_COLS, Ctx, ISSUE_COLS, SESSION_CLAIM_FILTER, row_to_claim, row_to_issue};
use crate::worker::{ReleaseBackoff, WORKER_RELEASED_AT};

mod types;
pub use types::*;

#[allow(
    clippy::struct_excessive_bools,
    reason = "each optional issue section can be requested independently"
)]
#[derive(Debug, Clone, Copy, Default)]
pub struct With {
    pub deps: bool,
    pub notes: bool,
    pub events: bool,
    pub claims: bool,
}

impl With {
    pub fn parse(s: &str) -> Self {
        let mut w = With {
            deps: true,
            ..Default::default()
        };
        for p in s.split(',').map(str::trim) {
            match p {
                "notes" => w.notes = true,
                "events" => w.events = true,
                "deps" => w.deps = true,
                "claims" | "runs" => w.claims = true,
                "all" => {
                    w.notes = true;
                    w.events = true;
                    w.claims = true;
                }
                _ => {}
            }
        }
        w
    }
}

fn rank(priority: &str) -> i64 {
    priority
        .strip_prefix('P')
        .and_then(|r| r.parse().ok())
        .unwrap_or(2)
}

impl Ctx<'_> {
    fn claim_view(&self, claim: Claim) -> Result<ClaimView> {
        let cause = self.restoration_cause(&claim.issue_id, claim.id)?;
        let result = self.restoration_result(cause.as_ref())?;
        let mut view = ClaimView::from(claim);
        view.cause = cause;
        view.result = result;
        Ok(view)
    }

    /// Resolve only the exact result identified by a claim's immediate cause.
    ///
    /// # Errors
    /// Fails if a referenced gate result is missing or cannot be decoded.
    pub fn restoration_result(&self, cause: Option<&Value>) -> Result<Option<RestorationResult>> {
        let Some(cause) = cause else { return Ok(None) };
        let Some(result_id) = cause["result_id"].as_str() else {
            return Ok(None);
        };
        match cause["kind"].as_str() {
            Some("gate_result") => self
                .gate_result(result_id)
                .map(RestorationResult::Gate)
                .map(Some),
            _ => Ok(None),
        }
    }

    /// Readiness, unsatisfied incoming blockers, due state, done-only progress,
    /// and outgoing edges to non-closed higher-priority issues (not a readiness forecast).
    #[must_use]
    pub fn derived(&self, issue: &Issue, blockers: &[Edge], blocks: &[Edge]) -> Derived {
        let blocked_by = if issue.blocker_mode.is_satisfied(blockers) {
            Vec::new()
        } else {
            blockers
                .iter()
                .filter(|b| !b.is_done())
                .map(|b| b.id.clone())
                .collect()
        };
        let ready = issue.state == State::Open && blocked_by.is_empty();
        let due = issue.state == State::Waiting
            && issue.next_check_at.is_some()
            && issue
                .next_check_at
                .as_deref()
                .is_none_or(|t| t.parse::<jiff::Timestamp>().is_ok_and(|t| t <= self.now));
        let mine = rank(&issue.priority);
        let higher_priority_edges = blocks
            .iter()
            .filter(|b| b.state != State::Closed && rank(&b.priority) < mine)
            .map(|b| Unblocks {
                id: b.id.clone(),
                priority: b.priority.clone(),
            })
            .collect();
        Derived {
            ready,
            blocked_by,
            due,
            unblocks_higher_priority: higher_priority_edges,
            progress: (!blockers.is_empty()).then(|| Progress {
                total: blockers.len(),
                closed: blockers.iter().filter(|b| b.is_done()).count(),
            }),
        }
    }

    /// The issue object: the shape `show --json` emits.
    ///
    /// # Errors
    /// Propagates errors loading related records, the schedule or requested history.
    pub fn issue_view(&self, issue: &Issue, with: With) -> Result<IssueView> {
        let waiting = if issue.state == State::Waiting {
            self.check_schedule()?.waiting.remove(&issue.id)
        } else {
            None
        };
        self.issue_view_with_waiting(issue, with, waiting)
    }

    fn issue_view_with_waiting(
        &self,
        issue: &Issue,
        with: With,
        waiting: Option<WaitingView>,
    ) -> Result<IssueView> {
        let claim = self.active_claim(&issue.id)?;
        let blocks = self.edges(&issue.id, true)?;
        let blockers = self.edges(&issue.id, false)?;
        let derived = self.derived(issue, &blockers, &blocks);
        Ok(IssueView {
            id: issue.id.clone(),
            repository: issue
                .repository_id
                .as_deref()
                .map(|id| self.repository(id))
                .transpose()?,
            title: issue.title.clone(),
            description: issue.description.clone(),
            content: issue.content.clone(),
            state: issue.state,
            priority: issue.priority.clone(),
            difficulty: issue.difficulty.clone(),
            issue_type: issue.issue_type.clone(),
            blocker_mode: issue.blocker_mode,
            epic: issue.epic.clone(),
            tags: issue.tags.clone(),
            close_reason: issue.close_reason.clone(),
            wake_count: (issue.wake_count > 0
                && matches!(issue.state, State::Waiting | State::Claimed))
            .then_some(issue.wake_count),
            gate_result: if waiting.is_none() {
                self.issue_gate_result(&issue.id)?
            } else {
                None
            },
            waiting,
            claim: claim.map(|claim| self.claim_view(claim)).transpose()?,
            deps: with.deps.then_some(Dependencies {
                blocked_by: blockers,
                blocks,
            }),
            links: self.links(&issue.id)?,
            derived,
            created_by: issue.created_by.clone(),
            created_at: issue.created_at.clone(),
            updated_at: issue.updated_at.clone(),
            closed_at: issue.closed_at.clone(),
            notes: with.notes.then(|| self.notes(&issue.id)).transpose()?,
            events: with.events.then(|| self.events(&issue.id)).transpose()?,
            claims: with
                .claims
                .then(|| -> Result<_> {
                    self.claims(&issue.id)?
                        .into_iter()
                        .map(|mut claim| -> Result<_> {
                            let released_at = claim.released_at.take();
                            let release_reason = claim.release_reason.take();
                            Ok(ClaimHistory {
                                claim: self.claim_view(claim)?,
                                released_at,
                                release_reason,
                            })
                        })
                        .collect::<Result<Vec<_>>>()
                })
                .transpose()?,
            runs: with
                .claims
                .then(|| self.run_history(&issue.id))
                .transpose()?,
        })
    }

    /// Resolve an issue and render its requested sections as JSON.
    ///
    /// # Errors
    /// Fails if the issue cannot be resolved, its data cannot be read or the view cannot be encoded.
    pub fn show(&self, id: &str, with: With) -> Result<Value> {
        let id = self.resolve_id(id)?;
        let issue = self.issue(&id)?;
        let mut value = serde_json::to_value(self.issue_view(&issue, with)?)?;
        if let Some(binding) = self.work_binding(&id)? {
            value["work_binding"] = json!(binding);
        }
        Ok(value)
    }

    /// Read notes and amendments in event order.
    ///
    /// # Errors
    /// Returns an error if the notes or their associated events cannot be read.
    pub fn notes(&self, id: &str) -> Result<Vec<Value>> {
        let mut st = self.conn.prepare(
            "SELECT n.seq, n.actor, n.at, n.body, n.amends, json_extract(e.payload, '$.wake')
             FROM note n JOIN event e ON e.seq = n.seq WHERE n.issue_id = ?1 ORDER BY n.seq",
        )?;
        let v = st
            .query_map([id], |r| {
                let mut note = json!({
                    "seq": r.get::<_, i64>(0)?, "actor": r.get::<_, String>(1)?, "at": r.get::<_, String>(2)?,
                    "body": r.get::<_, Option<String>>(3)?, "amends": r.get::<_, Option<i64>>(4)?,
                });
                if let Some(wake) = r.get::<_, Option<String>>(5)? {
                    note["wake"] = serde_json::from_str(&wake).unwrap_or(Value::Null);
                }
                Ok(note)
            })?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }

    /// Return the selected IDs in query order without hydrating issue details.
    ///
    /// # Errors
    /// Fails for invalid query terms or ordering, an out-of-range limit or a database error.
    pub fn matching_issue_ids(
        &self,
        q: &str,
        sort: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<String>> {
        let (sql, params) = self.issue_selection("i.id", q, sort, limit, None)?;
        let mut stmt = self.conn.prepare(&sql)?;
        Ok(stmt
            .query_map(rusqlite::params_from_iter(params.iter()), |row| row.get(0))?
            .collect::<std::result::Result<_, _>>()?)
    }

    /// `trk list`: issues matching the query.
    ///
    /// # Errors
    /// Fails if the selection is invalid or the matching issue views cannot be loaded.
    pub fn list(
        &self,
        q: &str,
        sort: Option<&str>,
        limit: Option<usize>,
    ) -> Result<Vec<IssueView>> {
        self.list_in_repository(q, sort, limit, None)
    }

    /// Resolve the explicit checkout in the same snapshot as the query.
    /// The issue graph remains global when computing readiness and dependencies.
    ///
    /// # Errors
    /// Propagates errors resolving the checkout, compiling the selection or loading issue views.
    pub fn list_in_repository(
        &self,
        q: &str,
        sort: Option<&str>,
        limit: Option<usize>,
        checkout: Option<&crate::repository::Checkout>,
    ) -> Result<Vec<IssueView>> {
        let (sql, params) = self.issue_selection(ISSUE_COLS, q, sort, limit, checkout)?;
        let mut st = self.conn.prepare(&sql)?;
        let issues: Vec<Issue> = st
            .query_map(rusqlite::params_from_iter(params.iter()), row_to_issue)?
            .collect::<std::result::Result<_, _>>()?;
        drop(st);
        self.issue_list_views(&issues)
    }

    /// Select ready work for automatic worker admission. A cooling issue
    /// does not consume a slot or count against the selection limit. Return
    /// the first deferred match encountered in the worker's selection order.
    ///
    /// # Errors
    /// Propagates selection, release history and issue view errors.
    pub fn list_supervised_worker_issues(
        &self,
        q: &str,
        sort: Option<&str>,
        limit: usize,
        checkout: Option<&crate::repository::Checkout>,
    ) -> Result<(Vec<IssueView>, Option<ReleaseBackoff>)> {
        let columns = format!("{ISSUE_COLS}, {WORKER_RELEASED_AT} AS worker_released_at");
        let (sql, params) =
            self.issue_selection(&columns, q, sort, (limit == 0).then_some(0), checkout)?;
        let mut stmt = self.conn.prepare(&sql)?;
        let cutoff = ReleaseBackoff::cutoff(self.now).into();
        let mut rows = stmt.query(rusqlite::params_from_iter(
            std::iter::once(&cutoff).chain(&params),
        ))?;
        let mut issues = Vec::new();
        let mut deferred = None;
        while issues.len() < limit {
            let Some(row) = rows.next()? else { break };
            if let Some(at) = row.get::<_, Option<String>>("worker_released_at")? {
                if deferred.is_none() {
                    deferred = Some(ReleaseBackoff::new(row.get("id")?, &at)?);
                }
            } else {
                issues.push(row_to_issue(row)?);
            }
        }
        Ok((self.issue_list_views(&issues)?, deferred))
    }

    fn issue_list_views(&self, issues: &[Issue]) -> Result<Vec<IssueView>> {
        let mut waiting = if issues.iter().any(|i| i.state == State::Waiting) {
            self.check_schedule()?.waiting
        } else {
            std::collections::HashMap::new()
        };
        let mut out = Vec::with_capacity(issues.len());
        for i in issues {
            out.push(self.issue_view_with_waiting(
                i,
                With {
                    deps: true,
                    ..Default::default()
                },
                waiting.remove(&i.id),
            )?);
        }
        Ok(out)
    }

    /// Restrict the selected rows, never the edges used to decide readiness.
    pub(crate) fn issue_selection(
        &self,
        columns: &str,
        q: &str,
        sort: Option<&str>,
        limit: Option<usize>,
        checkout: Option<&crate::repository::Checkout>,
    ) -> Result<(String, Vec<rusqlite::types::Value>)> {
        let compiled = query::compile(&query::parse(q)?, self)?;
        let mut sql = format!(
            "SELECT {columns} FROM issue_view i WHERE {}",
            compiled.where_sql
        );
        let mut params = compiled.params;
        if let Some(checkout) = checkout {
            // An unused checkout matches nothing, not unassociated work.
            sql.push_str(" AND i.repository_id = ?");
            params.push(self.repository_id(checkout)?.into());
        }
        sql.push_str(" ORDER BY ");
        sql.push_str(&query::order_by(sort)?);
        if let Some(n) = limit {
            sql.push_str(" LIMIT ?");
            params.push(
                i64::try_from(n)
                    .map_err(|_| crate::error::bad_args("issue limit is too large"))?
                    .into(),
            );
        }
        Ok((sql, params))
    }

    /// Test one issue against the shared query without ordering, limits or hydration.
    ///
    /// # Errors
    /// Returns an error if the query is invalid or cannot be evaluated.
    pub fn query_matches(&self, id: &str, q: &str) -> Result<bool> {
        let terms = query::parse(q)?;
        let mut compiled = query::compile(&terms, self)?;
        compiled
            .params
            .push(rusqlite::types::Value::Text(id.into()));
        Ok(self.conn.query_row(
            &format!(
                "SELECT EXISTS(SELECT 1 FROM issue_view i WHERE ({}) AND i.id = ?)",
                compiled.where_sql
            ),
            rusqlite::params_from_iter(compiled.params.iter()),
            |row| row.get(0),
        )?)
    }

    /// `trk log`: the merged timeline of one issue.
    ///
    /// # Errors
    /// Fails if the issue cannot be resolved or its events cannot be read.
    pub fn log(&self, id: &str) -> Result<Vec<Event>> {
        let id = self.resolve_id(id)?;
        self.events(&id)
    }

    /// Active and waiting agent sessions with their terminal and claim metadata.
    ///
    /// # Errors
    /// Propagates errors loading agent claims, their restoration records or the waiting schedule.
    pub fn runs(&self) -> Result<Vec<RunView>> {
        let mut st = self.conn.prepare(&format!(
            "SELECT {CLAIM_COLS}, a.harness, a.meta, i.title
             FROM claim c JOIN actor a ON a.id = c.actor JOIN issue i ON i.id = c.issue_id
             WHERE {SESSION_CLAIM_FILTER} AND a.kind = 'agent' ORDER BY c.claimed_at, c.id"
        ))?;
        let rows = st.query_map([], |r| {
            let c = row_to_claim(r)?;
            let harness: Option<String> = r.get(15)?;
            let meta: String = r.get(16)?;
            let title: String = r.get(17)?;
            Ok((c, harness, meta, title))
        })?;
        let mut out = vec![];
        let mut waiting = self.check_schedule()?.waiting;
        for row in rows {
            let (c, harness, meta, title) = row?;
            let issue = c.issue_id.as_str().to_owned();
            let state = if c.released_at.is_some() {
                State::Waiting
            } else {
                State::Claimed
            };
            let waiting = waiting.remove(&issue);
            out.push(RunView {
                claim: self.claim_view(c)?,
                issue,
                state,
                waiting,
                title,
                harness,
                meta: serde_json::from_str(&meta).unwrap_or(json!({})),
            });
        }
        Ok(out)
    }

    /// Issues counted by state.
    ///
    /// # Errors
    /// Returns an error if the database cannot supply counts by state.
    pub fn counts(&self) -> Result<BTreeMap<String, i64>> {
        let mut st = self
            .conn
            .prepare("SELECT state, count(*) FROM issue GROUP BY state")?;
        let v = st
            .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
            .collect::<std::result::Result<_, _>>()?;
        Ok(v)
    }
}
