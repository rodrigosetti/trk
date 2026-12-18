//! Shared query and saved-view defaults for listing and dispatch.

use trk_core::error::{Code, Error, Result};

use crate::env::Env;

pub(crate) struct Selection {
    pub query: String,
    pub fields: Option<Vec<String>>,
    pub sort: Option<String>,
    pub limit: Option<usize>,
}

pub(crate) fn resolve(
    env: &Env,
    q: &str,
    mut fields: Option<Vec<String>>,
    mut sort: Option<String>,
    mut limit: Option<usize>,
    ready: bool,
) -> Result<Selection> {
    let mut query = q.trim().to_string();
    if let Some(name) = query.strip_prefix('@') {
        let (name, rest) = name.split_once(' ').unwrap_or((name, ""));
        let view = env.user.views.get(name).ok_or_else(|| {
            Error::new(Code::NotFound, format!("no view '@{name}'")).with_hint(format!(
                "views: {}",
                env.user
                    .views
                    .keys()
                    .map(|k| format!("@{k}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            ))
        })?;
        query = format!("{} {rest}", view.query);
        fields = fields.or_else(|| view.fields.clone());
        sort = sort.or_else(|| view.sort.clone());
        limit = limit.or(view.limit);
    }
    if ready {
        query = format!("ready {query}");
    }
    Ok(Selection {
        query,
        fields,
        sort,
        limit,
    })
}

/// Recheck membership inside the claim transaction, preserving normal readiness errors.
pub(crate) fn revalidate(c: &trk_core::Ctx<'_>, id: &str, query: Option<&str>) -> Result<()> {
    if let Some(query) = query
        && !c.query_matches(id, query)?
        && c.query_matches(id, "ready")?
    {
        return Err(Error::new(
            Code::InvalidState,
            format!("{id} no longer matches the selection query"),
        )
        .with_issue(id));
    }
    Ok(())
}
