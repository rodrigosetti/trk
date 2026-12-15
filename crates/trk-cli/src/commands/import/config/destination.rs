//! Pin the catalogs used by existing destination work, not just the installation
//! defaults. Only stored, still-matching checkout identities select an overlay.
use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;
use serde_json::{Value, json};
use trk_core::repository::Checkout;

use super::inventory::{files, inspect, load};
use super::preview::effective;

fn context(home: &Path, checkout: Option<&Path>, blockers: &mut Vec<String>) -> Value {
    let path = home.join("config.toml");
    let mut installation = Value::Null;
    let Some(user) = load(&path, false, &mut installation, blockers) else {
        if installation["status"] == "absent" {
            blockers.push(format!(
                "{}: restore the installation manifest before import",
                path.display()
            ));
        }
        return installation;
    };
    let mut report = match checkout {
        None => {
            inspect(&user, &mut installation, blockers);
            installation
        }
        Some(root) => {
            let overlay = root.join(crate::env::DIR_NAME).join("config.toml");
            let mut report = json!({"status":"inherit", "path":path, "resources":[]});
            // Match Schema2::for_repository, including TRK_HOME in the checkout.
            if overlay != path {
                if let Some(project) = load(&overlay, false, &mut report, blockers) {
                    inspect(&project, &mut report, blockers);
                    report["effective"] = effective(
                        Some(user),
                        project,
                        home,
                        checkout,
                        None,
                        &mut report,
                        blockers,
                    );
                    return report;
                }
                if report["status"] != "absent" {
                    return report;
                }
            }
            report
        }
    };
    report["effective"] = effective(None, user, home, checkout, None, &mut report, blockers);
    report
}

pub(super) fn review(
    home: &Path,
    db: &Connection,
    blockers: &mut Vec<String>,
) -> rusqlite::Result<Value> {
    let mut report = context(home, None, blockers);
    let mut repositories = BTreeMap::new();
    let mut stmt = db.prepare(
        "SELECT id, primary_root, git_common_dir, git_identity FROM repository ORDER BY id",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let checkout = Checkout {
            primary_root: row.get(1)?,
            git_common_dir: row.get(2)?,
            git_identity: row.get(3)?,
        };
        let root = Path::new(&checkout.primary_root);
        let catalog = if root.is_absolute() && checkout.check_metadata().is_ok() {
            context(home, Some(root), blockers)
        } else {
            // Closed records remain readable without their original checkout.
            json!({"status":"unavailable", "checkout":checkout})
        };
        repositories.insert(id, catalog);
    }
    let mut stmt = db.prepare(
        "SELECT DISTINCT repository_id, type FROM issue WHERE state <> 'closed' ORDER BY 1,2",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: Option<String> = row.get(0)?;
        let name: String = row.get(1)?;
        let selected = match &id {
            None => Some(&report),
            Some(id) => repositories.get(id),
        };
        if !selected.is_some_and(|context| {
            context["effective"]["types"][&name]["preview"]["status"] == "available"
        }) {
            blockers.push(format!(
                "destination: restore the checkout and effective route for active type {name} in {} before import",
                id.as_deref().unwrap_or("the installation")
            ));
        }
    }
    report["files"] = files(
        std::iter::once(&report).chain(repositories.values()),
        blockers,
    );
    report["repositories"] = json!(repositories);
    Ok(report)
}
