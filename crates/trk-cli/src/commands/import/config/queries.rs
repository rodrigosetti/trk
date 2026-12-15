//! Preserving a query byte-for-byte is not sufficient when its keys change.
//! Inspect predicates, never search/replace text, and keep query values private.
use std::collections::BTreeSet;
use std::path::Path;

use serde_json::{Value, json};
use trk_core::query::{self, Op, QueryCtx, Term, Val};

use super::inventory::{Graph, digest};

struct Preview;

impl QueryCtx for Preview {
    fn me(&self) -> Option<String> {
        Some("agent:preview:import".into())
    }

    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::UNIX_EPOCH
    }

    fn resolve_id(&self, _: &str) -> trk_core::Result<String> {
        Err(trk_core::error::bad_args("project-local issue selection"))
    }
}

pub(super) fn inspect(
    graph: &Graph,
    path: &Path,
    associated: bool,
    blockers: &mut Vec<String>,
) -> Value {
    let manifest = graph.manifest(&graph.root);
    let mut epics = BTreeSet::new();
    let mut pattern = false;
    let views = manifest.views.iter().map(|(name, view)| {
        (
            "view",
            name,
            view.query.as_deref().unwrap_or_default(),
            view.sort.as_deref(),
        )
    });
    let workers = manifest.workers.iter().map(|(name, worker)| {
        let q = worker.query.trim();
        // A leading @view is expanded once at runtime. Its own query is checked
        // above; inspect the additional AND terms here, not the view spelling.
        let terms = q
            .strip_prefix('@')
            .map_or(q, |s| s.split_once(' ').map_or("", |(_, rest)| rest));
        ("worker", name, terms, None)
    });
    for (kind, name, query, sort) in views.chain(workers) {
        let invalid = || {
            format!(
                "{}: repair the {kind} {} query or sort before conversion",
                path.display(),
                name.as_str()
            )
        };
        let Ok(terms) = query::parse(query) else {
            blockers.push(invalid());
            continue;
        };
        let mut identity = false;
        for term in &terms {
            let Term::Pred {
                name, op, values, ..
            } = term
            else {
                continue;
            };
            match name.as_str() {
                "id" | "blocks" | "blocked-by" => identity = true,
                "repo" if associated => identity = true,
                "epic" => {
                    for value in values {
                        if !matches!(op, Op::Eq | Op::Ne)
                            || value.text().contains(['*', '?', '['])
                            || matches!(value, Val::Word(word) if word == "me")
                        {
                            pattern = true;
                        } else if !value.text().is_empty() {
                            epics.insert(digest(value.text().as_bytes()));
                        }
                    }
                }
                _ => {}
            }
        }
        if identity {
            blockers.push(format!(
                "{}: {kind} {} selects project-local issue or repository identities; reconcile the selection against the import mapping",
                path.display(), name.as_str()
            ));
        } else if query::compile(&terms, &Preview).is_err() || query::order_by(sort).is_err() {
            blockers.push(invalid());
        }
    }
    json!({"epic_sha256":epics, "epic_pattern":pattern})
}
