//! Adoption changes future routing only. No claim, session or receipt is copied.
use std::path::Path;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Code, Ctx, Error, Result, State};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct WorkTarget {
    pub id: String,
    pub reference: String,
    pub label: String,
    pub state: String,
    pub inputs: serde_json::Map<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WorkBinding {
    pub revision: i64,
    pub previous_revision: Option<i64>,
    pub actor: String,
    pub at: String,
    pub repository_id: String,
    pub git_identity: String,
    pub workflow: String,
    pub landing: String,
    pub policy: String,
    pub resolver_digest: Option<String>,
    pub provider: serde_json::Value,
    pub source_repository: String,
    pub destination_repository: String,
    pub branch: String,
    pub base: String,
    pub observed_head: String,
    pub target: Option<WorkTarget>,
    pub worktree: String,
    pub worktree_identity: String,
}

#[derive(Debug, Serialize)]
pub struct AdoptionPreparation {
    pub repository_id: String,
    pub branch: String,
    pub worktree: String,
    pub actor: String,
    pub at: String,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

fn conflict(message: &str) -> Error {
    Error::new(Code::StaleIssue, message)
        .with_hint("inspect the issue and preview adoption again; no binding changed")
}

impl Ctx<'_> {
    // Offline previews can read an old installation before its first writable open.
    fn has_bindings(&self) -> Result<bool> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get::<_, u32>(0))?
            >= 32)
    }

    /// # Errors
    /// Reports unreadable or malformed binding history.
    pub fn work_binding(&self, id: &str) -> Result<Option<WorkBinding>> {
        if !self.has_bindings()? {
            return Ok(None);
        }
        let record: Option<String> = self
            .conn
            .query_row(
                "SELECT record FROM work_binding WHERE issue_id=?1 ORDER BY revision DESC LIMIT 1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        record
            .map(|r| serde_json::from_str(&r).map_err(Error::from))
            .transpose()
    }

    /// A branch can return to its own earlier checkout, never one belonging to another issue.
    /// # Errors
    /// Refuses competing ownership, including a retained native run or interrupted preparation.
    pub fn check_branch_owner(&self, id: &str, repository: &str, branch: &str) -> Result<()> {
        if !self.has_bindings()? {
            return Ok(());
        }
        let owner: Option<(String, Option<String>)> = self.conn.query_row(
            "SELECT issue_id, json_extract(record,'$.worktree') FROM work_binding
             WHERE issue_id<>?1 AND json_extract(record,'$.repository_id')=?2 AND json_extract(record,'$.branch')=?3
             UNION ALL SELECT issue_id, worktree FROM adoption_intent WHERE issue_id<>?1 AND repository_id=?2 AND branch=?3
             UNION ALL SELECT issue_id, worktree FROM run WHERE issue_id<>?1 AND repository_id=?2 AND branch=?3
               AND resources_collected_at IS NULL AND NOT EXISTS (SELECT 1 FROM import_mapping WHERE run_id=run.id)
             LIMIT 1", params![id, repository, branch], |r| Ok((r.get(0)?, r.get(1)?)),
        ).optional()?;
        if let Some((owner, path)) = owner {
            return Err(Error::new(
                Code::Busy,
                format!(
                    "branch {branch} belongs to issue {owner} at {}",
                    path.as_deref().unwrap_or("an unrecorded path")
                ),
            )
            .with_detail("owner", owner)
            .with_detail("worktree", path)
            .with_hint("inspect the owning issue; do not reuse or move its workspace"));
        }
        Ok(())
    }

    // Preparation and binding paths are canonical at reservation. Protect those
    // recorded names even if an old checkout disappears or is replaced.
    fn check_adopted_path(&self, id: &str, path: &Path) -> Result<()> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT issue_id, json_extract(record,'$.worktree') FROM work_binding WHERE issue_id<>?1
             UNION ALL SELECT issue_id, worktree FROM adoption_intent WHERE issue_id<>?1",
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let reserved = row
                .get_ref(1)?
                .as_str()
                .map_err(|_| Error::new(Code::DbCorrupt, "missing reserved adoption workspace"))?;
            if overlaps(path, Path::new(reserved)) {
                return Err(Error::new(
                    Code::Busy,
                    "worktree reserved by another issue's adoption",
                )
                .with_detail("owner", row.get::<_, String>(0)?)
                .with_detail("worktree", reserved)
                .with_hint("choose a worktree outside the reserved checkout and its parents"));
            }
        }
        Ok(())
    }

    pub(crate) fn check_claim_resources(
        &self,
        id: &str,
        worktree: Option<&str>,
        terminal: Option<&str>,
    ) -> Result<()> {
        if let Some(path) = worktree {
            self.check_adopted_path(id, &crate::repository::worktree_path(Path::new(path))?)?;
        }
        self.check_gc_overlap(worktree, terminal)
    }

    /// Check both directions of workspace ownership for preview and again
    /// under the write lock at reservation and publication.
    ///
    /// # Errors
    /// Rejects an overlap with another issue's adopted work or active claim.
    pub fn check_adoption_workspace(&self, id: &str, path: &Path) -> Result<()> {
        let target = crate::repository::worktree_path(path)?;
        if self.has_bindings()? {
            self.check_adopted_path(id, &target)?;
        }
        let mut stmt = self.conn.prepare_cached(
            "SELECT issue_id, worktree FROM claim WHERE issue_id<>?1
             AND released_at IS NULL AND worktree IS NOT NULL",
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let claimed = row
                .get_ref(1)?
                .as_str()
                .map_err(|_| Error::new(Code::DbCorrupt, "invalid claim workspace"))?;
            let path = Path::new(claimed);
            let message = if overlaps(&target, path) {
                "workspace was claimed by another issue"
            } else {
                match crate::repository::worktree_path(path) {
                    Ok(resolved) if !overlaps(&target, &resolved) => continue,
                    Ok(_) => "workspace was claimed by another issue",
                    Err(_) => "cannot establish the location of another issue's claimed workspace",
                }
            };
            return Err(conflict(message)
                .with_detail("owner", row.get::<_, String>(0)?)
                .with_detail("worktree", claimed));
        }
        Ok(())
    }

    fn inactive_repository(&self, id: &str) -> Result<String> {
        let issue = self.issue(id)?;
        let refuse = |message: &str, hint: &str| {
            Error::new(Code::InvalidState, message)
                .with_issue(id)
                .with_hint(hint)
        };
        let repository = issue.repository_id.ok_or_else(|| {
            refuse(
                "adoption requires a repository issue",
                "select a compatible repository and issue type first",
            )
        })?;
        if issue.state == State::Waiting || self.executions()?.iter().any(|e| e.issue_id == id) {
            return Err(refuse(
                "a wait or queue execution still owns this issue",
                "finish or explicitly resume the wait and end the session before adoption",
            ));
        }
        if self
            .conn
            .prepare(
                "SELECT 1 FROM worker_attempt WHERE issue=?1 AND phase IN ('reserved','launching')
             UNION ALL SELECT 1 FROM run WHERE issue_id=?1 AND phase IN ('reserved','launching')",
            )?
            .exists([id])?
        {
            return Err(refuse(
                "a launch is reserved or uncertain",
                "resolve the original launch and release its claim before adoption",
            ));
        }
        if issue.state != State::Open || self.active_claim(id)?.is_some() {
            return Err(refuse(
                "adoption requires an open, unclaimed issue",
                "reopen closed work or have the current owner release the claim first",
            ));
        }
        if self
            .conn
            .prepare(
                "SELECT 1 FROM run r LEFT JOIN run_session s ON s.run_id=r.id WHERE r.issue_id=?1
             AND (r.ended_at IS NULL OR (s.pid IS NOT NULL AND s.revoked=0 AND r.outcome='expired'))
             UNION ALL SELECT 1 FROM worker_attempt WHERE issue=?1 AND phase<>'ended'",
            )?
            .exists([id])?
        {
            return Err(refuse(
                "a retained session may still recover authority",
                "resolve the original supervisor or worker session before adoption",
            ));
        }
        Ok(repository)
    }

    /// # Errors
    /// Rejects unavailable issues and uncertain or concurrent ownership. Never sweeps a lease.
    pub fn adoption_revision(&self, id: &str) -> Result<i64> {
        self.inactive_repository(id)?;
        let blockers = self.blocked_by(id)?;
        if !blockers.is_empty() {
            return Err(
                Error::new(Code::Blocked, "resolve issue dependencies before adoption")
                    .with_detail("blocked_by", json!(blockers)),
            );
        }
        self.issue_revision(id)
    }

    fn preparation(
        &self,
        id: &str,
        repo: &str,
        branch: &str,
    ) -> Result<Option<AdoptionPreparation>> {
        Ok(self
            .conn
            .query_row(
                "SELECT repository_id,branch,worktree,actor,at FROM adoption_intent
             WHERE issue_id=?1 AND repository_id=?2 AND branch=?3",
                params![id, repo, branch],
                |row| {
                    Ok(AdoptionPreparation {
                        repository_id: row.get(0)?,
                        branch: row.get(1)?,
                        worktree: row.get(2)?,
                        actor: row.get(3)?,
                        at: row.get(4)?,
                    })
                },
            )
            .optional()?)
    }

    /// A pending preparation can have a different path from the last publication.
    /// # Errors
    /// Reports competing ownership or unreadable history for the selected branch.
    pub fn adoption_workspace(
        &self,
        id: &str,
        repo: &str,
        branch: &str,
    ) -> Result<(Option<WorkBinding>, Option<AdoptionPreparation>)> {
        self.check_branch_owner(id, repo, branch)?;
        if !self.has_bindings()? {
            return Ok((None, None));
        }
        let record: Option<String> = self.conn.query_row(
            "SELECT record FROM work_binding WHERE issue_id=?1 AND json_extract(record,'$.repository_id')=?2
             AND json_extract(record,'$.branch')=?3 ORDER BY revision DESC LIMIT 1",
            params![id, repo, branch], |row| row.get(0),
        ).optional()?;
        let published = record.map(|r| serde_json::from_str(&r)).transpose()?;
        Ok((published, self.preparation(id, repo, branch)?))
    }

    fn require_adoption_operator(&self) -> Result<()> {
        if self.actor()?.is_agent() || self.opts.run_authority.is_some() {
            return Err(Error::new(
                Code::NotPermitted,
                "only a human outside a managed run can apply adoption",
            ));
        }
        Ok(())
    }

    /// # Errors
    /// Requires an inactive issue and a preparation matching this exact branch.
    pub fn inactive_preparation(&self, id: &str, branch: &str) -> Result<AdoptionPreparation> {
        let repo = self.inactive_repository(id)?;
        if self.has_bindings()?
            && let Some(preparation) = self.preparation(id, &repo, branch)?
        {
            return Ok(preparation);
        }
        Err(Error::new(
            Code::NotFound,
            format!("no pending preparation for {id} on branch {branch}"),
        ))
    }

    /// Called under the installation maintenance lock, never while a publisher is active.
    /// # Errors
    /// Requires a human operator and an inactive issue. Leaves published history intact.
    pub fn abandon_preparation(&self, id: &str, branch: &str) -> Result<AdoptionPreparation> {
        self.require_adoption_operator()?;
        let preparation = self.inactive_preparation(id, branch)?;
        self.conn.execute(
            "DELETE FROM adoption_intent WHERE issue_id=?1 AND repository_id=?2 AND branch=?3",
            params![id, preparation.repository_id, branch],
        )?;
        self.conn.execute(
            "UPDATE issue SET updated_at=?2 WHERE id=?1",
            params![id, self.ts()],
        )?;
        self.event(
            Some(id),
            "set",
            json!({"changes":{"adoption_preparation":{"from":preparation,"to":null}}}),
        )?;
        Ok(preparation)
    }

    fn guard_adoption(&self, id: &str, revision: i64, binding: &WorkBinding) -> Result<()> {
        self.require_adoption_operator()?;
        if self.adoption_revision(id)? != revision
            || self.issue(id)?.repository_id.as_ref() != Some(&binding.repository_id)
            || self
                .repository(&binding.repository_id)?
                .checkout
                .git_identity
                != binding.git_identity
            || self.work_binding(id)?.map(|b| b.revision) != binding.previous_revision
        {
            return Err(conflict(
                "issue or previous binding changed during adoption",
            ));
        }
        self.check_branch_owner(id, &binding.repository_id, &binding.branch)?;
        self.check_adoption_workspace(id, Path::new(&binding.worktree))
    }

    /// # Errors
    /// Records an exclusive recovery path only after checking the inspection's lifecycle revision.
    pub fn begin_adoption(&self, id: &str, revision: i64, binding: &WorkBinding) -> Result<()> {
        self.guard_adoption(id, revision, binding)?;
        self.conn.execute(
            "INSERT INTO adoption_intent(issue_id,repository_id,branch,worktree,actor,at) VALUES (?1,?2,?3,?4,?5,?6)
             ON CONFLICT(repository_id,branch) DO NOTHING",
            params![id,binding.repository_id,binding.branch,binding.worktree,self.actor_str()?,self.ts()],
        )?;
        self.require_intent(id, binding)
    }

    fn require_intent(&self, id: &str, binding: &WorkBinding) -> Result<()> {
        if !self.conn.prepare("SELECT 1 FROM adoption_intent WHERE issue_id=?1 AND repository_id=?2 AND branch=?3 AND worktree=?4")?
            .exists(params![id,binding.repository_id,binding.branch,binding.worktree])? {
            return Err(conflict("adoption preparation changed"));
        }
        Ok(())
    }

    /// # Errors
    /// Publishes only the prepared revision. The event and revision commit together.
    pub fn publish_adoption(
        &self,
        id: &str,
        revision: i64,
        binding: &mut WorkBinding,
    ) -> Result<()> {
        self.guard_adoption(id, revision, binding)?;
        self.require_intent(id, binding)?;
        if binding.worktree_identity.is_empty()
            || binding.revision != binding.previous_revision.unwrap_or(0) + 1
        {
            return Err(conflict("invalid prepared workspace or revision"));
        }
        binding.actor = self.actor_str()?;
        binding.at = self.ts();
        self.conn.execute(
            "INSERT INTO work_binding(issue_id,revision,record) VALUES (?1,?2,?3)",
            params![id, binding.revision, serde_json::to_string(binding)?],
        )?;
        self.conn.execute(
            "DELETE FROM adoption_intent WHERE issue_id=?1 AND worktree=?2",
            params![id, binding.worktree],
        )?;
        self.conn.execute(
            "UPDATE issue SET updated_at=?2 WHERE id=?1",
            params![id, binding.at],
        )?;
        self.event(
            Some(id),
            "set",
            json!({"changes":{"work_binding":{"from":binding.previous_revision,"to":binding}}}),
        )?;
        Ok(())
    }
}
