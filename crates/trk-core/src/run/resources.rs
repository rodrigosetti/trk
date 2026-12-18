//! Launch intent alone cannot distinguish a failed creation from a reused path.

use std::path::{Path, PathBuf};

use super::{Code, Ctx, Deserialize, Error, Result, RunRecord, Serialize, bad_args, json};
use crate::repository::file_identity;

/// A recorded absolute session path, not proof of current ownership. Collection
/// separately matches the home, run key, inode and canonical path before removal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(try_from = "PathBuf")]
pub struct SessionDirectory(PathBuf);

impl TryFrom<PathBuf> for SessionDirectory {
    type Error = &'static str;

    fn try_from(path: PathBuf) -> std::result::Result<Self, Self::Error> {
        if !path.is_absolute()
            || path
                .components()
                .any(|part| part == std::path::Component::ParentDir)
            || path.parent().and_then(Path::file_name) != Some("sessions".as_ref())
        {
            return Err("expected an absolute session directory under sessions");
        }
        Ok(Self(path))
    }
}

impl SessionDirectory {
    #[must_use]
    pub fn as_path(&self) -> &Path {
        &self.0
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RunResources {
    pub run_id: crate::identity::RunId,
    pub home_identity: String,
    pub session_dir: SessionDirectory,
    pub session_identity: String,
    pub worktree: Option<String>,
    pub worktree_identity: Option<String>,
    pub branch: Option<String>,
    pub branch_log: Option<String>,
}

impl RunResources {
    /// Called after materialization, outside the launch transaction. Git appends
    /// to the branch reflog across commits; deleting a branch removes its log.
    ///
    /// # Errors
    /// Fails if the session or worktree has no verifiable filesystem identity.
    pub fn capture(run: &RunRecord, session: &Path) -> Result<Self> {
        Ok(Self {
            home_identity: file_identity(
                session
                    .parent()
                    .and_then(Path::parent)
                    .ok_or_else(|| bad_args("missing session home"))?,
            )?,
            run_id: run.id.clone(),
            session_dir: SessionDirectory::try_from(session.to_owned()).map_err(bad_args)?,
            session_identity: file_identity(session)?,
            worktree: run.worktree.clone(),
            worktree_identity: run
                .worktree
                .as_deref()
                .map(Path::new)
                .map(file_identity)
                .transpose()?,
            branch: run.branch.clone(),
            branch_log: Self::branch_identity(run),
        })
    }

    #[must_use]
    pub fn branch_identity(run: &RunRecord) -> Option<String> {
        let branch = run.branch.as_deref()?;
        let log = Path::new(&run.checkout.as_ref()?.git_common_dir)
            .join("logs/refs/heads")
            .join(branch);
        file_identity(&log).ok()
    }
}

impl Ctx<'_> {
    ///
    /// # Errors
    /// Rejects stale launch admission or a record from another actor.
    pub fn record_resources(&self, resources: &RunResources) -> Result<()> {
        let run = self.run_record(&resources.run_id)?;
        if run.actor != self.actor_str()?
            || run.phase != "reserved"
            || run.authority_generation != super::AuthorityGeneration::INITIAL
        {
            return Err(Error::new(
                Code::InvalidState,
                "original launch admission has ended",
            ));
        }
        self.event(
            Some(&run.issue_id),
            "set",
            json!({"run_resources": resources}),
        )?;
        Ok(())
    }

    /// Check the other side of GC's live-resource snapshot. A claim, wake or
    /// late terminal binding cannot enter a reserved path during external I/O.
    pub(crate) fn check_gc_overlap(
        &self,
        workspace: Option<&str>,
        terminal: Option<&str>,
    ) -> Result<()> {
        if workspace.is_none() && terminal.is_none() {
            return Ok(());
        }
        if !self
            .conn
            .query_row("SELECT EXISTS(SELECT 1 FROM gc_reservation)", [], |r| {
                r.get::<_, bool>(0)
            })?
        {
            return Ok(());
        }
        let mut stmt = self.conn.prepare(
            "SELECT c.terminal, r.worktree, x.block_id FROM gc_reservation g
             JOIN claim c ON c.issue_id = g.issue_id LEFT JOIN run r ON r.id = c.run_id
             LEFT JOIN rex_run x ON x.run_id = r.id
             UNION ALL
             SELECT NULL, json_extract(e.payload, '$.run_resources.session_dir'), NULL
             FROM gc_reservation g JOIN event e ON e.issue_id = g.issue_id
             WHERE e.op = 'set' AND json_type(e.payload, '$.run_resources') = 'object'",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let matching_terminal = terminal.is_some_and(|name| {
                [0, 2]
                    .iter()
                    .any(|&i| row.get_ref(i).ok().and_then(|v| v.as_str().ok()) == Some(name))
            });
            let overlap = workspace.zip(row.get::<_, Option<String>>(1)?).is_some_and(
                |(workspace, target)| {
                    let path = Path::new(workspace);
                    path.starts_with(&target)
                        || path
                            .canonicalize()
                            .is_ok_and(|path| path.starts_with(&target))
                },
            );
            if matching_terminal || overlap {
                return Err(Error::new(
                    Code::Busy,
                    "resource is reserved for garbage collection; retry after it finishes",
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::SessionDirectory;

    #[test]
    fn session_paths_roundtrip_but_cannot_escape_their_parent() {
        let json = r#""/home/trk/sessions/0001""#;
        let path: SessionDirectory = serde_json::from_str(json).unwrap();
        assert_eq!(serde_json::to_string(&path).unwrap(), json);
        for invalid in [
            "sessions/0001",
            "/other/0001",
            "/home/../sessions/0001",
            "/home/sessions/..",
        ] {
            assert!(SessionDirectory::try_from(std::path::PathBuf::from(invalid)).is_err());
        }
    }
}
