//! Repository associations and explicit checkout discovery. Reading stored
//! associations never needs the checkout to exist.

use std::path::{Path, PathBuf};

use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{Issue, State};
use crate::store::Ctx;

mod git;

/// Physical identity shared by checkout discovery and materialized run resources.
///
/// # Errors
/// Returns the filesystem error if the metadata cannot be read.
pub fn file_identity(path: &Path) -> std::io::Result<String> {
    git::identity(path)
}

/// Resolve aliases even when a claim or adoption precedes checkout creation.
/// Resolve relative CLI inputs at the caller, not in the installation server.
///
/// # Errors
/// Rejects ambiguous paths, broken symlinks and inaccessible ancestors.
pub fn worktree_path(path: &Path) -> Result<PathBuf> {
    if !path.is_absolute() {
        return Err(bad_args("worktree must be an absolute path"));
    }
    let mut prefix = path;
    loop {
        match prefix.canonicalize() {
            Ok(mut resolved) => {
                if prefix != path {
                    resolved.push(path.strip_prefix(prefix).map_err(std::io::Error::other)?);
                }
                return Ok(resolved);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                // Only append ordinary missing components. In particular, a
                // missing directory followed by `..` cannot be resolved safely.
                if prefix.file_name().is_none()
                    || !matches!(prefix.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
                {
                    return Err(bad_args(format!(
                        "cannot resolve worktree path {}; check missing parents and symlinks",
                        path.display()
                    )));
                }
                prefix = prefix.parent().ok_or(error)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
}

/// Canonical paths and the physical identity of the common directory, not a
/// remote URL. A linked worktree supplies the same values as its primary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Checkout {
    pub primary_root: String,
    pub git_common_dir: String,
    pub git_identity: String,
}

impl Checkout {
    pub(crate) fn from_row(row: &Row<'_>, start: usize) -> rusqlite::Result<Option<Self>> {
        let Some(primary_root) = row.get(start)? else {
            return Ok(None);
        };
        Ok(Some(Self {
            primary_root,
            git_common_dir: row.get(start + 1)?,
            git_identity: row.get(start + 2)?,
        }))
    }

    fn validate(&self) -> Result<()> {
        if !Path::new(&self.primary_root).is_absolute()
            || !Path::new(&self.git_common_dir).is_absolute()
            || self.git_identity.trim().is_empty()
        {
            return Err(bad_args(
                "expected absolute checkout paths and a Git directory identity",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Repository {
    pub id: String,
    #[serde(flatten)]
    pub checkout: Checkout,
    pub label: Option<String>,
    pub unavailable_since: Option<String>,
}

fn row_to_repository(row: &Row<'_>) -> rusqlite::Result<Repository> {
    Ok(Repository {
        id: row.get(0)?,
        checkout: Checkout::from_row(row, 1)?.ok_or_else(|| {
            rusqlite::Error::InvalidColumnType(
                1,
                "primary_root".into(),
                rusqlite::types::Type::Null,
            )
        })?,
        label: row.get(4)?,
        unavailable_since: row.get(5)?,
    })
}

const SELECT: &str = "SELECT id, primary_root, git_common_dir, git_identity, label, unavailable_since FROM repository";

impl Ctx<'_> {
    ///
    /// # Errors
    /// Reports an unknown repository or a failed database read.
    pub fn repository(&self, id: &str) -> Result<Repository> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id = ?1"), [id], row_to_repository)
            .optional()?
            .ok_or_else(|| not_found("repository", id))
    }

    ///
    /// # Errors
    /// Returns a database error if the inventory cannot be read or decoded.
    pub fn repositories(&self) -> Result<Vec<Repository>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{SELECT} ORDER BY primary_root"))?;
        Ok(stmt
            .query_map([], row_to_repository)?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// A read-only lookup. Partial identity matches need explicit repair, not
    /// automatic relocation or a second registration at an occupied path.
    ///
    /// # Errors
    /// Rejects invalid checkout metadata, conflicting identities and failed database reads.
    pub fn repository_id(&self, checkout: &Checkout) -> Result<Option<String>> {
        checkout.validate()?;
        let found: Option<(String, bool)> = self
            .conn
            .query_row(
                "SELECT id, primary_root = ?1 AND git_common_dir = ?2 AND git_identity = ?3
             FROM repository WHERE primary_root = ?1 OR git_common_dir = ?2 OR git_identity = ?3",
                params![
                    checkout.primary_root,
                    checkout.git_common_dir,
                    checkout.git_identity
                ],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match found {
            Some((_, false)) => Err(Error::new(
                Code::InvalidState,
                "checkout conflicts with a recorded repository",
            )
            .with_hint(
                "restore the recorded checkout or use `trk repo move OLD_PATH NEW_PATH` after moving it",
            )),
            Some((id, true)) => Ok(Some(id)),
            None => Ok(None),
        }
    }

    /// Associate an issue or human-controlled worker with this checkout in a
    /// write transaction. Previews and ordinary lookups use `repository_id`.
    ///
    /// # Errors
    /// Rejects invalid or conflicting identities and failed database reads or writes.
    pub fn associate(&self, checkout: &Checkout) -> Result<String> {
        if let Some(id) = self.repository_id(checkout)? {
            return Ok(id);
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO repository (id, primary_root, git_common_dir, git_identity) VALUES (?1, ?2, ?3, ?4)",
            params![id, checkout.primary_root, checkout.git_common_dir, checkout.git_identity],
        )?;
        Ok(id)
    }

    /// Rebind the same physical Git directory to its new primary path. This
    /// modifies only the inventory; runs and accepted waits remain immutable.
    ///
    /// # Errors
    /// Rejects unknown, occupied, mismatched or in-use checkouts and database failures.
    pub fn move_repository(&self, old_root: &str, checkout: &Checkout) -> Result<Repository> {
        checkout.validate()?;
        let mut repository = self
            .conn
            .query_row(
                &format!("{SELECT} WHERE primary_root = ?1"),
                [old_root],
                row_to_repository,
            )
            .optional()?
            .ok_or_else(|| not_found("recorded repository path", old_root))?;
        let conflict: bool = self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM repository WHERE id <> ?1
                AND (primary_root = ?2 OR git_common_dir = ?3 OR git_identity = ?4)
            )",
            params![
                repository.id,
                checkout.primary_root,
                checkout.git_common_dir,
                checkout.git_identity,
            ],
            |row| row.get(0),
        )?;
        if conflict {
            return Err(Error::new(
                Code::InvalidState,
                "destination conflicts with another recorded repository",
            ));
        }
        if repository.checkout.git_identity != checkout.git_identity {
            return Err(Error::new(
                Code::InvalidState,
                "destination has a different Git common directory identity",
            )
            .with_hint("move the original checkout; a copy or a clone is not a relocation"));
        }
        let in_use: bool = self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM issue i WHERE i.repository_id = ?1
                AND (EXISTS (SELECT 1 FROM claim c WHERE c.issue_id = i.id AND c.released_at IS NULL)
                     OR EXISTS (SELECT 1 FROM check_lock l WHERE l.current_issue_id = i.id)
                     OR EXISTS (SELECT 1 FROM queue_execution x WHERE x.issue_id = i.id)
                     OR (i.state = 'waiting' AND 'gated' = (
                         SELECT json_extract(w.snapshot, '$.kind') FROM accepted_wait w
                         WHERE w.issue_id = i.id ORDER BY w.revision DESC LIMIT 1
                     )))
                UNION ALL
                SELECT 1 FROM run r LEFT JOIN run_session s ON s.run_id = r.id
                WHERE r.repository_id = ?1
                  AND (r.ended_at IS NULL OR (s.revoked = 0 AND s.pid IS NOT NULL))
                UNION ALL
                SELECT 1 FROM gc_reservation g JOIN run r ON r.issue_id = g.issue_id
                WHERE r.repository_id = ?1
            )",
            [&repository.id],
            |row| row.get(0),
        )?;
        if in_use {
            return Err(Error::new(
                Code::InvalidState,
                "repository has live ownership or an executable wait",
            )
            .with_hint("resolve the active claims, runs and executable waits before relocating"));
        }
        self.conn.execute(
            "UPDATE repository SET primary_root = ?2, git_common_dir = ?3, unavailable_since = NULL
             WHERE id = ?1",
            params![
                repository.id,
                checkout.primary_root,
                checkout.git_common_dir
            ],
        )?;
        self.event(
            None,
            "set",
            serde_json::json!({
                "repository_move": {
                    "id": repository.id,
                    "from": repository.checkout,
                    "to": checkout,
                },
            }),
        )?;
        repository.checkout = checkout.clone();
        repository.unavailable_since = None;
        Ok(repository)
    }

    pub(crate) fn check_reassignment(&self, issue: &Issue) -> Result<()> {
        if issue.state != State::Open || self.active_claim(&issue.id)?.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "only open, unclaimed issues can change repository",
            )
            .with_issue(&issue.id));
        }
        let retained: bool = self.conn.query_row(
            "SELECT EXISTS (
                SELECT 1 FROM check_lock WHERE current_issue_id = ?1
                UNION ALL SELECT 1 FROM queue_execution WHERE issue_id = ?1
                UNION ALL SELECT 1 FROM work_binding WHERE issue_id = ?1
                UNION ALL SELECT 1 FROM adoption_intent WHERE issue_id = ?1
                UNION ALL
                SELECT 1 FROM run r LEFT JOIN run_session s ON s.run_id = r.id
                WHERE r.issue_id = ?1 AND (r.ended_at IS NULL OR (s.revoked = 0 AND s.pid IS NOT NULL)
                  OR (r.resources_collected_at IS NULL AND r.repository_id IS NOT NULL
                      AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.run_id=r.id)
                      AND (r.branch IS NOT NULL OR r.worktree <> r.primary_root)))
             )",
            [&issue.id],
            |row| row.get(0),
        )?;
        if retained {
            return Err(Error::new(
                Code::InvalidState,
                "retained execution resources prevent repository reassignment",
            )
            .with_issue(&issue.id));
        }
        Ok(())
    }
}
