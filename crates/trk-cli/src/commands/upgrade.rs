//! Upgrade inspection deliberately bypasses Env and Store's migrate-on-open path.
use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;
use serde_json::json;
use trk_core::error::Result;
use trk_core::seed;

use crate::Global;
use crate::env::{DB_NAME, Location};
use crate::install_source::{self, Source, Status};
use crate::render::Out;

mod application;
mod semantic;
pub(super) use application::apply;

#[derive(Serialize)]
struct Resources {
    status: &'static str,
    reason: Option<String>,
    missing: Vec<String>,
    added_on_install: Vec<String>,
    customized: Vec<String>,
}

impl Resources {
    fn empty(status: &'static str, reason: Option<String>) -> Self {
        Self {
            status,
            reason,
            missing: vec![],
            added_on_install: vec![],
            customized: vec![],
        }
    }
}

fn compare(dir: &Path, source: &Source) -> Result<Resources> {
    let (preset, from, minimal) = match source {
        Source::Bundle { composition, .. } => (composition.as_str(), None, false),
        Source::Manifest { path, composition } if composition == "local" => {
            ("local", Some(path.as_path()), false)
        }
        Source::Shared => ("local", None, true),
        Source::Manifest { .. } => {
            return Ok(Resources::empty(
                "unavailable",
                Some("unsupported recorded composition".into()),
            ));
        }
    };
    let files = super::install::source_files(preset, from, minimal)?;
    let mut resources = Resources::empty("available", None);
    for (relative, content) in &files {
        let name = relative.to_string_lossy().into_owned();
        let installed = match std::fs::read(dir.join(relative)) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                resources.missing.push(name.clone());
                // Matches ordinary install's no-new-overrides filter.
                if from.is_some() || name == ".gitignore" || name == "config.toml" {
                    resources.added_on_install.push(name);
                }
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        {
            let different = if name == "config.toml" {
                match (
                    super::install::config_bytes(&installed, from.is_none()),
                    super::install::config_bytes(content, from.is_none()),
                ) {
                    (Some(local), Some(seed)) => local != seed,
                    _ => installed != content.as_ref(),
                }
            } else {
                installed != content.as_ref()
            };
            if different {
                resources.customized.push(name);
            }
        }
    }
    Ok(resources)
}

pub(super) fn run(
    g: &Global,
    bundle: Option<&str>,
    from: Option<&Path>,
    minimal: bool,
    candidate: Option<&Path>,
) -> Result<Out> {
    let loc = Location::find(g)?;
    if !loc.installed() {
        return Err(loc.not_installed());
    }
    let provenance = install_source::status(&loc.home.dir);
    let selected = if minimal {
        Some(Source::Shared)
    } else if let Some(path) = from {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        if !path.is_file() {
            return Err(trk_core::error::bad_args(
                "--from requires an explicit TOML bundle manifest, not a directory",
            ));
        }
        Some(Source::Manifest {
            path,
            composition: "local".into(),
        })
    } else if let Some(name) = bundle {
        if !seed::PRESETS.contains(&name) {
            return Err(trk_core::error::bad_args(format!(
                "unknown standard bundle composition {name:?}"
            ))
            .with_hint("run `trk install --list-bundles`"));
        }
        Some(Source::Bundle {
            name: "builtin:standard@1".into(),
            composition: name.into(),
        })
    } else {
        match provenance {
            Status::Available { source } => Some(source),
            _ => None,
        }
    };
    inspect(&loc, selected.as_ref(), candidate)
}

// Ordinary reads may start automation. Inspect only the preview's private
// database copy, including outstanding launches even after a claim expires.
fn activity(database: &Path) -> Result<serde_json::Value> {
    let store = trk_core::Store::open_read_only(database, trk_core::StoreOpts::default())?;
    store.read(None, |c| {
        let mut attempts = 0;
        for name in c.worker_names()? {
            attempts += c.worker_attempts(&name)?.len();
        }
        let queue = c.queue()?;
        Ok(json!({
            "claimed": c.counts()?.get("claimed").copied().unwrap_or_default(),
            "sessions": c.runs()?.len(),
            "worker_attempts": attempts,
            "queue_locked": c.check_lock()?.is_some() || !c.executions()?.is_empty(),
            "queue_active": queue.runner.is_some() || queue.supervisor.is_some(),
        }))
    })
}

fn inspect(loc: &Location, selected: Option<&Source>, candidate: Option<&Path>) -> Result<Out> {
    let provenance = install_source::status(&loc.home.dir);
    crate::schema2::Schema2::validate_versions(&trk_core::config::ConfigDir::new(&loc.home.dir))?;

    // Copy DB + WAL/journal under source locks. SQLite recovery, if needed,
    // touches only this disposable copy. Never call Store::open/install here.
    let snapshot = tempfile::tempdir()?;
    let database = snapshot.path().join(DB_NAME);
    super::show_snapshot::copy(&loc.home.db, &database)?;
    let conn = rusqlite::Connection::open(&database)?;
    let current: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let target = trk_core::store::schema_version();
    let minimum = trk_core::store::MIN_SCHEMA_VERSION;
    let admission = trk_core::Store::check_upgrade(&database);
    let supported_version = current >= i64::from(minimum) && current <= i64::from(target);
    let pending = if supported_version {
        i64::from(target) - current
    } else {
        0
    };
    let backup_required = admission.is_ok() && pending > 0;
    let status = if current > i64::from(target) {
        "newer"
    } else if !supported_version {
        "unsupported"
    } else if admission.is_err() {
        "blocked"
    } else if pending > 0 {
        "pending"
    } else {
        "current"
    };
    let resources = match selected {
        Some(source) => compare(&loc.home.dir, source)
            .unwrap_or_else(|error| Resources::empty("unavailable", Some(error.to_string()))),
        None => match &provenance {
            Status::Unavailable { reason, .. } => {
                Resources::empty("unavailable", Some(reason.clone()))
            }
            _ => Resources::empty("unknown", Some("no recorded install source".into())),
        },
    };
    let semantic = semantic::preview(loc, &conn, selected, &provenance, candidate)?;
    let mut warnings = vec![
        "Before applying: finish sessions, stop queue writers and observers, back up the entire tracker directory and retain the old binary; restart processes with the new binary afterward.".to_owned(),
    ];
    if resources.status != "available" {
        warnings.push("Resource comparison is incomplete. Select an available source explicitly with --bundle NAME, --from MANIFEST or --minimal; no source is guessed.".into());
    }
    if let Err(error) = &admission {
        warnings.push(error.to_string());
    }
    warnings.push("Differing files may be local customizations or changed defaults; provenance does not record original file contents. Only schema-2 configuration is supported; no implicit configuration conversion is performed.".into());
    let command = selected
        .filter(|_| resources.status == "available" && admission.is_ok())
        .map(|source| {
            let mut args = vec![
                "env".to_owned(),
                format!("TRK_HOME={}", loc.home.dir.display()),
                "trk".to_owned(),
                "install".into(),
            ];
            match source {
                Source::Bundle { composition, .. } => {
                    args.extend(["--bundle".into(), composition.clone()]);
                }
                Source::Manifest { path, .. } => {
                    args.extend(["--from".into(), path.to_string_lossy().into_owned()]);
                }
                Source::Shared => args.push("--minimal".into()),
            }
            args
        });
    let preserves = [
        "Existing configuration, issue data and custom resources; no implicit configuration conversion or deletion.",
        "Recorded install provenance, including unknown provenance.",
        "Custom resources are retained; configuration changes require an explicit reviewed candidate.",
    ];
    let refreshes = [
        "Pending SQLite migrations (with automatic backup for an existing nonempty database)",
        "Shared user agent skill",
    ];
    let activity = (status == "current")
        .then(|| activity(&database))
        .transpose()?;
    // Ordinary activity needs the current scheduler schema. Check durable
    // ownership separately, even on a pending, unmigrated snapshot.
    let offline_blockers = admission
        .is_ok()
        .then(|| trk_core::import_plan::Inventory::upgrade_blockers(&conn))
        .transpose()?;
    let data = json!({
        "read_only": true, "home": loc.home.dir, "dir": loc.home.dir,
        "install_source": provenance, "selected_source": selected,
        "activity": activity, "offline_blockers": offline_blockers,
        "database": {"current_version": current, "target_version": target, "minimum_supported_version": minimum, "pending_migrations": pending, "status": status,
            "admission_error": admission.as_ref().err().map(trk_core::Error::to_json),
            "backup_required": backup_required, "backup_directory": loc.home.dir.join("backups"),
            "backup_policy": "On successful migration keep five historical automatic snapshots; failed attempts replace the pending snapshot. Manual backups are preserved."},
        "resources": resources,
        "semantic_migration": semantic,
        "apply": {"supported":admission.is_ok(), "command": command, "preserves": preserves, "refreshes": refreshes},
        "warnings": warnings,
    });
    let mut text = format!(
        "Upgrade preview (read-only)\nhome      {}\nsource    {}\ndatabase  {current} -> {target} ({status}; {pending} pending migrations)\nbackup    {}\nresources {}",
        loc.home.dir.display(),
        provenance,
        if backup_required {
            "automatic snapshot on apply; make a full manual backup first"
        } else {
            "no automatic snapshot needed; make a full manual backup before upgrading"
        },
        resources.status
    );
    if let Some(reason) = &resources.reason {
        let _ = write!(text, "\n          {reason}");
    }
    for (label, paths) in [
        ("Missing seed files", &resources.missing),
        ("Added by ordinary install", &resources.added_on_install),
        (
            "Local customizations or changed defaults (kept)",
            &resources.customized,
        ),
    ] {
        if !paths.is_empty() {
            let _ = write!(text, "\n\n{label}:\n  {}", paths.join("\n  "));
        }
    }
    text.push_str("\n\nSchema-2 semantic migration (explicit hash approval required):\n");
    text.push_str(&serde_json::to_string_pretty(&semantic)?);
    text.push_str("\n\nApplying ordinary install preserves:");
    for line in preserves {
        let _ = write!(text, "\n  {line}");
    }
    text.push_str("\nRefreshes on apply:");
    for line in refreshes {
        let _ = write!(text, "\n  {line}");
    }
    if let Some(command) = command {
        let _ = write!(
            text,
            "\nApply command (argv): {}",
            serde_json::to_string(&command)?
        );
    }
    for warning in warnings {
        let _ = write!(text, "\nwarning: {warning}");
    }
    Ok(Out::Text(text, data))
}
