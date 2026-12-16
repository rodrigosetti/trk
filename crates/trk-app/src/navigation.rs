//! Installation-wide navigation without hydrating issue bodies or runs.
use serde::Serialize;
use trk_core::model::Epic;
use trk_core::{Ctx, Result};

#[derive(Serialize)]
pub struct Navigation {
    issues: Vec<Node>,
    /// Each pair is [prerequisite, dependent].
    edges: Vec<(String, String)>,
    epics: Vec<Epic>,
}

#[derive(Serialize)]
struct Node {
    id: String,
    title: String,
    state: String,
    close_reason: Option<String>,
    priority: String,
    epic: Option<String>,
    repository_id: Option<String>,
    blocker_mode: String,
}

pub fn index(c: &Ctx<'_>) -> Result<Navigation> {
    let mut issues = c.conn.prepare(
        "SELECT id, title, state, close_reason, priority, epic, repository_id, blocker_mode
         FROM issue ORDER BY id",
    )?;
    let issues = issues
        .query_map([], |r| {
            Ok(Node {
                id: r.get(0)?,
                title: r.get(1)?,
                state: r.get(2)?,
                close_reason: r.get(3)?,
                priority: r.get(4)?,
                epic: r.get(5)?,
                repository_id: r.get(6)?,
                blocker_mode: r.get(7)?,
            })
        })?
        .collect::<std::result::Result<_, _>>()?;
    let mut edges = c
        .conn
        .prepare("SELECT src, dst FROM dep ORDER BY src, dst")?;
    Ok(Navigation {
        issues,
        edges: edges
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<std::result::Result<_, _>>()?,
        epics: c.epics(true)?,
    })
}
