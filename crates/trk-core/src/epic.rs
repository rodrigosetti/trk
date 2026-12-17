//! Explicit, curated issue groupings.

use rusqlite::{OptionalExtension, params};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::error::{Code, Error, Result};
use crate::model::Epic;
use crate::store::Ctx;

const EPIC_SELECT: &str = "SELECT e.name, e.description, e.created_by, e.created_at, e.archived_at,
    (SELECT count(*) FROM issue i WHERE i.epic = e.name) FROM epic e";

fn row_to_epic(row: &rusqlite::Row<'_>) -> rusqlite::Result<Epic> {
    Ok(Epic {
        name: row.get(0)?,
        description: row.get(1)?,
        created_by: row.get(2)?,
        created_at: row.get(3)?,
        archived_at: row.get(4)?,
        issue_count: row.get(5)?,
    })
}

fn check_name(name: &str) -> Result<()> {
    let mut bytes = name.bytes();
    if !bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        || !bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(
            Error::new(Code::InvalidField, format!("invalid epic name '{name}'")).with_hint(
                "use a lowercase letter followed by lowercase letters, digits, or hyphens",
            ),
        );
    }
    Ok(())
}

impl Ctx<'_> {
    fn epic_named(&self, name: &str) -> Result<Option<Epic>> {
        Ok(self
            .conn
            .query_row(
                &format!("{EPIC_SELECT} WHERE e.name = ?1"),
                [name],
                row_to_epic,
            )
            .optional()?)
    }

    fn require_epic(&self, name: &str) -> Result<Epic> {
        self.epic_named(name)?.ok_or_else(|| {
            Error::new(Code::InvalidField, format!("unknown epic '{name}'"))
                .with_hint("choose an existing epic")
        })
    }

    pub(crate) fn check_epic_assignment(&self, name: &str) -> Result<()> {
        let active: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM epic WHERE name = ?1 AND archived_at IS NULL)",
            [name],
            |row| row.get(0),
        )?;
        if active {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT name FROM epic WHERE archived_at IS NULL ORDER BY name")?;
        let allowed = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Err(Error::new(
            Code::InvalidField,
            format!("unknown or archived epic '{name}'"),
        )
        .with_detail("allowed", json!(allowed))
        .with_hint("choose an active epic from allowed, or omit epic if none fits"))
    }

    /// Create a curated epic. No issue claim is required, including for agents.
    pub fn create_epic(&self, name: &str, description: &str) -> Result<Epic> {
        check_name(name)?;
        if self.epic_named(name)?.is_some() {
            return Err(Error::new(
                Code::InvalidField,
                format!("epic '{name}' already exists"),
            ));
        }
        self.conn.execute(
            "INSERT INTO epic (name, description, created_by, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![name, description, self.actor_str(), self.ts()],
        )?;
        self.event(
            None,
            "epic_create",
            json!({"name": name, "description": description}),
        )?;
        self.require_epic(name)
    }

    /// List epics in name order, counting members in every issue state.
    pub fn epics(&self, include_archived: bool) -> Result<Vec<Epic>> {
        let mut stmt = self.conn.prepare(&format!(
            "{EPIC_SELECT} WHERE ?1 OR e.archived_at IS NULL ORDER BY e.name"
        ))?;
        Ok(stmt
            .query_map([include_archived], row_to_epic)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Count only matching members, without hydrating issues or scoping the
    /// catalog itself. An unfiltered catalog also includes empty epics.
    pub fn epics_matching(
        &self,
        include_archived: bool,
        q: &str,
        sort: Option<&str>,
        limit: Option<usize>,
        checkout: Option<&crate::repository::Checkout>,
    ) -> Result<Vec<Epic>> {
        if checkout.is_none() && q.trim().is_empty() && limit.is_none() {
            return self.epics(include_archived);
        }
        let (members, mut params) = self.issue_selection("i.epic", q, sort, limit, checkout)?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT e.name, e.description, e.created_by, e.created_at, e.archived_at, count(*)
             FROM ({members}) m JOIN epic e ON e.name = m.epic
             WHERE ? OR e.archived_at IS NULL GROUP BY e.name ORDER BY e.name"
        ))?;
        params.push(include_archived.into());
        Ok(stmt
            .query_map(rusqlite::params_from_iter(params), row_to_epic)?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }

    /// Replace the description without changing identity, archival or membership.
    pub fn edit_epic(&self, name: &str, description: &str) -> Result<Epic> {
        self.update_epic(self.require_epic(name)?, name, Some(description))
    }

    /// Rename the epic; its foreign key cascades membership without per-issue edits.
    pub fn rename_epic(&self, old: &str, new: &str) -> Result<Epic> {
        check_name(new)?;
        self.update_epic(self.require_epic(old)?, new, None)
    }

    /// Optimistic write token for the catalog entry, not its changing member count.
    pub fn epic_revision(&self, epic: &Epic) -> Result<String> {
        // The last catalog event also catches edits that changed a value and
        // then changed it back, and names that were vacated and reused.
        let seq: i64 = self.conn.query_row(
            "SELECT coalesce((SELECT seq FROM event WHERE issue_id IS NULL AND (
                  (op IN ('epic_create', 'epic_archive') AND json_extract(payload, '$.name') = ?1)
               OR (op = 'epic_rename' AND json_extract(payload, '$.to') = ?1)
               OR (op = 'set' AND json_extract(payload, '$.epic') = ?1))
             ORDER BY seq DESC LIMIT 1), 0)",
            [&epic.name],
            |row| row.get(0),
        )?;
        let digest = Sha256::digest(serde_json::to_vec(&(
            seq,
            &epic.name,
            &epic.description,
            &epic.created_by,
            &epic.created_at,
            &epic.archived_at,
        ))?);
        Ok(data_encoding::HEXLOWER.encode(&digest))
    }

    fn checked_epic(&self, name: &str, revision: &str) -> Result<Epic> {
        if let Some(epic) = self.epic_named(name)?
            && self.epic_revision(&epic)? == revision
        {
            return Ok(epic);
        }
        Err(Error::new(Code::StaleEpic, "review the current epic"))
    }

    /// Save both fields together under the write transaction's revision check.
    pub fn edit_epic_checked(
        &self,
        name: &str,
        revision: &str,
        new_name: &str,
        description: &str,
    ) -> Result<Epic> {
        let epic = self.checked_epic(name, revision)?;
        check_name(new_name)?;
        self.update_epic(epic, new_name, Some(description))
    }

    fn update_epic(&self, epic: Epic, name: &str, description: Option<&str>) -> Result<Epic> {
        let description = description.unwrap_or(&epic.description);
        let renamed = epic.name != name;
        let described = epic.description != description;
        if !renamed && !described {
            return Ok(epic);
        }
        if renamed && self.epic_named(name)?.is_some() {
            return Err(Error::new(
                Code::InvalidField,
                format!("epic '{name}' already exists"),
            ));
        }
        self.conn.execute(
            "UPDATE epic SET name = ?2, description = ?3 WHERE name = ?1",
            params![epic.name, name, description],
        )?;
        if renamed {
            self.event(None, "epic_rename", json!({"from": epic.name, "to": name}))?;
        }
        if described {
            self.event(
                None,
                "set",
                json!({
                    "epic": name,
                    "changes": {"description": {"from": epic.description, "to": description}}
                }),
            )?;
        }
        self.require_epic(name)
    }

    /// Archive without removing existing members. Repeated archival is a no-op.
    pub fn archive_epic(&self, name: &str) -> Result<Epic> {
        self.archive(self.require_epic(name)?)
    }

    /// Archive only the catalog entry the client reviewed.
    pub fn archive_epic_checked(&self, name: &str, revision: &str) -> Result<Epic> {
        self.archive(self.checked_epic(name, revision)?)
    }

    fn archive(&self, epic: Epic) -> Result<Epic> {
        let name = &epic.name;
        if epic.archived_at.is_some() {
            return Ok(epic);
        }
        self.conn.execute(
            "UPDATE epic SET archived_at = ?2 WHERE name = ?1",
            params![name, self.ts()],
        )?;
        self.event(None, "epic_archive", json!({"name": name}))?;
        self.require_epic(name)
    }
}
