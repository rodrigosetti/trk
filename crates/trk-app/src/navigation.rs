//! Installation-wide navigation without hydrating issue bodies or runs.
use serde::Serialize;
use trk_core::model::Epic;
use trk_core::{Ctx, Result};

#[derive(Serialize)]
pub struct Navigation {
    issues: Vec<Node>,
    /// Each pair is `(prerequisite, dependent)`.
    edges: Vec<(String, String)>,
    epics: Vec<VersionedEpic>,
}

#[derive(Serialize)]
struct VersionedEpic {
    #[serde(flatten)]
    epic: Epic,
    revision: String,
}

#[derive(Serialize)]
struct Node {
    id: String,
    title: String,
    state: String,
    close_reason: Option<String>,
    priority: String,
    #[serde(rename = "type")]
    issue_type: String,
    epic: Option<String>,
    repository_id: Option<String>,
    blocker_mode: String,
    tags: Vec<String>,
}

/// # Errors
/// Returns an error if issues, dependency edges or epic revisions cannot
/// be read, or if stored tag data cannot be decoded.
pub fn index(c: &Ctx<'_>) -> Result<Navigation> {
    let mut statement = c.conn.prepare(
        "SELECT id, title, state, close_reason, priority, epic, repository_id, blocker_mode, tags, type
         FROM issue ORDER BY id",
    )?;
    let mut rows = statement.query([])?;
    let mut issues = Vec::new();
    while let Some(r) = rows.next()? {
        issues.push(Node {
            id: r.get(0)?,
            title: r.get(1)?,
            state: r.get(2)?,
            close_reason: r.get(3)?,
            priority: r.get(4)?,
            epic: r.get(5)?,
            repository_id: r.get(6)?,
            blocker_mode: r.get(7)?,
            tags: serde_json::from_str(&r.get::<_, String>(8)?)?,
            issue_type: r.get(9)?,
        });
    }
    let mut edges = c
        .conn
        .prepare("SELECT src, dst FROM dep ORDER BY src, dst")?;
    Ok(Navigation {
        issues,
        edges: edges
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?,
        epics: c
            .epics(true)?
            .into_iter()
            .map(|epic| {
                let revision = c.epic_revision(&epic)?;
                Ok(VersionedEpic { epic, revision })
            })
            .collect::<Result<_>>()?,
    })
}
