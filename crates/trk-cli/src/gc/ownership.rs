//! Snapshot durable owners under the GC reservation. Filesystem and process
//! verification deliberately happen after the write transaction has ended.

use super::{
    BTreeSet, Claim, Ctx, Path, PathBuf, Resource, Result, json, legacy_hc, protected_terminals,
    resolved,
};
use rusqlite::OptionalExtension;
use trk_core::repository::Checkout;
use trk_core::run::{RunRecord, RunResources};
use trk_core::system::{Liveness, process_identity, process_liveness};

pub(super) struct Owner {
    pub claim: Claim,
    pub recovered: bool,
    pub run: Option<RunRecord>,
    pub resources: Option<RunResources>,
    pub blocked: Option<&'static str>,
}

pub(super) struct Targets {
    pub owners: Vec<Owner>,
    pub checkout: Option<Checkout>,
    pub terminals: Vec<String>,
    pub protected: Vec<PathBuf>,
    pub adopted_branches: BTreeSet<String>,
    supervisors: Vec<(i64, String, String)>,
    pub gate_artifacts: Option<Resource>,
}

impl Targets {
    pub(super) fn load(c: &Ctx<'_>, id: &str, host: Option<&str>) -> Result<Self> {
        let issue = c.issue(id)?;
        let checkout = issue
            .repository_id
            .as_deref()
            .map(|id| c.repository(id))
            .transpose()?
            .map(|r| r.checkout);
        let mut owners = Vec::new();
        let mut supervisors = Vec::new();
        let mut seen = BTreeSet::new();
        let mut claims = c.claims(id)?;
        // A wake replaces the claim, not the run or its resources.
        claims.sort_by_key(|claim| std::cmp::Reverse(claim.id));
        for mut claim in claims {
            if let Some(run) = &claim.run_id
                && !seen.insert(run.clone())
            {
                continue;
            }
            let run = claim
                .run_id
                .as_deref()
                .map(|id| c.run_record(id))
                .transpose()?;
            let imported: bool = c.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM import_mapping WHERE claim_id = ?1 OR run_id = ?2)",
                (claim.id, &claim.run_id),
                |r| r.get(0),
            )?;
            let mut blocked = imported.then_some("imported history is not a local cleanup grant");
            let mut resources = None;
            if let Some(run) = &run
                && !imported
            {
                if run.issue_id.as_str() != id
                    || run.actor != claim.actor
                    || run.host != claim.host
                    || run.launcher != claim.launcher
                    || run.terminal != claim.terminal
                    || run.worktree != claim.worktree
                    || Some(run.authority_generation) != claim.authority_generation
                    || run.ended_at.is_none()
                {
                    blocked = Some("claim and ended run ownership disagree");
                } else if run.repository_id != issue.repository_id || run.checkout != checkout {
                    blocked = Some("recorded repository moved or no longer matches the run");
                } else if run.worker.is_some() && c.worker_route_unconfirmed(&run.id)? {
                    // The pair proves resource ownership, not that the proposed
                    // terminal was ever created. Never close that name.
                    claim.terminal = None;
                }
                if let Some(process) = c.conn.query_row(
                    "SELECT pid, birth, host FROM run_session WHERE run_id = ?1 AND pid IS NOT NULL",
                    [&run.id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                ).optional()? {
                    supervisors.push(process);
                }
                let mut stmt = c.conn.prepare(
                    "SELECT json_extract(e.payload, '$.run_resources') FROM event e
                     WHERE e.issue_id = ?1 AND e.actor = ?2 AND e.op = 'set'
                       AND json_extract(e.payload, '$.run_resources.run_id') = ?3
                       AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.event_seq = e.seq)",
                )?;
                let mut rows = stmt.query((id, &run.actor, &run.id))?;
                if let Some(row) = rows.next()? {
                    resources =
                        serde_json::from_str::<RunResources>(&row.get::<_, String>(0)?).ok();
                    if rows.next()?.is_some()
                        || resources
                            .as_ref()
                            .is_none_or(|r| r.worktree != run.worktree || r.branch != run.branch)
                    {
                        blocked = Some("ambiguous or mismatched materialized resources");
                    }
                } else if run.launch_intent.is_some() {
                    blocked = Some("no proof that this launch materialized its resources");
                }
            }
            let recovered = claim.launcher.as_deref().is_none_or(str::is_empty)
                && legacy_hc::recorded(c, &claim)?;
            owners.push(Owner {
                claim,
                recovered,
                run,
                resources,
                blocked,
            });
        }
        let mut stmt = c.conn.prepare(
            "SELECT worktree FROM claim c JOIN issue i ON i.id = c.issue_id
               WHERE c.issue_id <> ?1 AND worktree IS NOT NULL AND (released_at IS NULL OR i.state = 'waiting')
             UNION SELECT worktree FROM run WHERE issue_id <> ?1 AND ended_at IS NULL AND worktree IS NOT NULL
             UNION SELECT wait_cwd FROM issue WHERE state = 'waiting' AND wait_cwd IS NOT NULL
             UNION SELECT primary_root FROM repository
             UNION SELECT git_common_dir FROM repository",
        )?;
        let mut protected: Vec<_> = stmt
            .query_map([id], |r| r.get::<_, String>(0).map(PathBuf::from))?
            .collect::<rusqlite::Result<_>>()?;
        // A launch in adopted work proves use, never ownership for deletion.
        // Protect superseded bindings and interrupted preparations too, even
        // when a different, earlier run recorded the same path or branch.
        let mut adopted_branches = BTreeSet::new();
        if c.conn
            .pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?
            >= 32
        {
            let mut adopted = c.conn.prepare(
                "SELECT json_extract(record, '$.worktree'),
                        CASE WHEN json_extract(record, '$.repository_id') = ?1
                             THEN json_extract(record, '$.branch') END FROM work_binding
                 UNION ALL SELECT worktree, CASE WHEN repository_id = ?1 THEN branch END
                 FROM adoption_intent",
            )?;
            let mut rows = adopted.query([issue.repository_id.as_deref()])?;
            while let Some(row) = rows.next()? {
                protected.push(PathBuf::from(row.get::<_, String>(0)?));
                if let Some(branch) = row.get::<_, Option<String>>(1)? {
                    adopted_branches.insert(branch);
                }
            }
        }
        // Handler blobs are content-addressed and shared. The wait, not any
        // one launch, owns the journal across retries and replacement runs.
        let mut waits = c.conn.prepare(
            "SELECT w.wait_id, count(g.result_id) FROM accepted_wait w
             LEFT JOIN gate_result g ON g.wait_id = w.wait_id
             WHERE w.issue_id = ?1 AND json_extract(w.snapshot, '$.kind') = 'gated'
             GROUP BY w.wait_id ORDER BY w.revision",
        )?;
        let items = waits.query_map([id], |row| {
            Ok(json!({
                "wait_id": row.get::<_, String>(0)?,
                "attempts": row.get::<_, i64>(1)?,
                "status": "skipped",
                "reason": "shared gate executables and historical operation journals, attempts and receipts are retained"
            }))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        let gate_artifacts = (!items.is_empty()).then(|| Resource::summary(items, ""));
        Ok(Self {
            owners,
            checkout,
            terminals: protected_terminals(c, id, host)?,
            protected,
            adopted_branches,
            supervisors,
            gate_artifacts,
        })
    }

    pub(super) fn live(&self, host: Option<&str>) -> bool {
        self.supervisors.iter().any(|(pid, birth, machine)| {
            Some(machine.as_str()) != host
                || (process_liveness(*pid) != Liveness::Gone
                    && process_identity(*pid).is_none_or(|p| p.birth == *birth))
        })
    }

    pub(super) fn protects(&self, target: &Path) -> bool {
        self.protected.iter().any(|path| {
            path.starts_with(target) || resolved(path).is_ok_and(|p| p.starts_with(target))
        })
    }
}
