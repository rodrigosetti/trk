//! Git discovery belongs to the caller. No filesystem access is needed to read
//! an association, even if the checkout has disappeared.

use std::path::Path;

use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::error::{Code, Error, Result, bad_args, not_found};
use crate::model::{Issue, State};
use crate::store::Ctx;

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
        checkout: Checkout::from_row(row, 1)?.expect("repository root is not nullable"),
        label: row.get(4)?,
        unavailable_since: row.get(5)?,
    })
}

const SELECT: &str = "SELECT id, primary_root, git_common_dir, git_identity, label, unavailable_since FROM repository";

impl Ctx<'_> {
    pub fn repository(&self, id: &str) -> Result<Repository> {
        self.conn
            .query_row(&format!("{SELECT} WHERE id = ?1"), [id], row_to_repository)
            .optional()?
            .ok_or_else(|| not_found("repository", id))
    }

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
    pub fn repository_id(&self, checkout: &Checkout) -> Result<Option<String>> {
        if !Path::new(&checkout.primary_root).is_absolute()
            || !Path::new(&checkout.git_common_dir).is_absolute()
            || checkout.git_identity.trim().is_empty()
        {
            return Err(bad_args(
                "expected absolute checkout paths and a Git directory identity",
            ));
        }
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
                "verify the primary root and Git identity; repair a moved checkout explicitly",
            )),
            Some((id, true)) => Ok(Some(id)),
            None => Ok(None),
        }
    }

    /// Only inside the issue's BEGIN IMMEDIATE write. No preview or lookup
    /// may register an unused checkout.
    pub(crate) fn associate(&self, checkout: &Checkout) -> Result<String> {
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

    pub(crate) fn check_reassignment(&self, issue: &Issue) -> Result<()> {
        if issue.state != State::Open || self.active_claim(&issue.id)?.is_some() {
            return Err(Error::new(
                Code::InvalidState,
                "only open, unclaimed issues can change repository",
            )
            .with_issue(&issue.id));
        }
        let retained: bool = self.conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM run r LEFT JOIN run_session s ON s.run_id = r.id
             WHERE r.issue_id = ?1 AND (r.ended_at IS NULL OR (s.revoked = 0 AND s.pid IS NOT NULL)
               OR (r.resources_collected_at IS NULL AND r.repository_id IS NOT NULL
                   AND (r.branch IS NOT NULL OR r.worktree <> r.primary_root))))",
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
