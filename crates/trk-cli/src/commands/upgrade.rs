//! Upgrade inspection deliberately bypasses Env and Store's migrate-on-open path.
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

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
    local_only: Vec<String>,
    upgrades: Vec<String>,
}

impl Resources {
    fn empty(status: &'static str, reason: Option<String>) -> Self {
        Self {
            status,
            reason,
            missing: vec![],
            added_on_install: vec![],
            customized: vec![],
            local_only: vec![],
            upgrades: vec![],
        }
    }
}

fn config_bytes(bytes: &[u8], builtin: bool) -> Option<toml::Table> {
    let template = std::str::from_utf8(bytes)
        .ok()?
        .replace("{{EMAIL_LINE}}", "")
        .replace("{{PREFIX}}", "trk")
        .replace("{{DEFAULT_TYPE}}", seed::DEFAULT_TYPE)
        .replace("{{BASE}}", "\"main\"")
        .replace("{{LANDING}}", "\"merge\"");
    let mut table: toml::Table = toml::from_str(&template).ok()?;
    // Identity and install-time machine preferences are not resource drift.
    for (section, keys) in [
        ("user", &["email"][..]),
        ("issues", &["prefix"][..]),
        ("run", &["base"][..]),
    ]
    .into_iter()
    .chain(builtin.then_some(("harness", &["prefer"][..])))
    {
        if let Some(value) = table.get_mut(section).and_then(toml::Value::as_table_mut) {
            for key in keys {
                value.remove(*key);
            }
            if value.is_empty() {
                table.remove(section);
            }
        }
    }
    if builtin {
        for (section, key) in [("launcher", "use"), ("compute", "default")] {
            if let Some(value) = table.get_mut(section).and_then(toml::Value::as_table_mut) {
                value.remove(key);
                if value.is_empty() {
                    table.remove(section);
                }
            }
        }
    }
    Some(table)
}

// Only resource trees: never traverse runtime worktrees, sessions or backups.
fn local_resources(dir: &Path, prefix: &Path, paths: &mut BTreeSet<PathBuf>) -> Result<()> {
    let path = dir.join(prefix);
    let entries = match std::fs::read_dir(&path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let relative = prefix.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            local_resources(dir, &relative, paths)?;
        } else {
            paths.insert(relative);
        }
    }
    Ok(())
}

fn compare(dir: &Path, source: &Source) -> Result<Resources> {
    let config = std::fs::read(dir.join("config.toml"))?;
    let legacy = std::str::from_utf8(&config)
        .ok()
        .and_then(|text| toml::from_str::<toml::Table>(text).ok())
        .is_none_or(|table| table.get("schema").and_then(toml::Value::as_integer) != Some(2));
    let (preset, from, minimal) = match source {
        Source::Bundle { composition, .. } => (composition.as_str(), None, false),
        Source::Preset { name } => (name.as_str(), None, false),
        Source::Manifest { path, composition } if composition == "local" => {
            ("local", Some(path.as_path()), false)
        }
        Source::Custom { path } => ("local", Some(path.as_path()), false),
        Source::Shared => ("local", None, true),
        _ => {
            return Ok(Resources::empty(
                "unavailable",
                Some("unsupported recorded composition".into()),
            ));
        }
    };
    let (files, _) = super::install::source_files(preset, from, minimal, legacy)?;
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
        if std::str::from_utf8(&installed)
            .ok()
            .and_then(|text| seed::upgraded_resource(&name, text))
            .is_some()
        {
            resources.upgrades.push(name);
        } else {
            let different = if name == "config.toml" {
                match (
                    config_bytes(&installed, from.is_none()),
                    config_bytes(content, from.is_none()),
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
    let mut local = BTreeSet::new();
    for prefix in ["agents", "types", "prompts", "harnesses"] {
        local_resources(dir, Path::new(prefix), &mut local)?;
    }
    resources.local_only = local
        .into_iter()
        .filter(|path| !files.contains_key(path))
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    Ok(resources)
}

pub(super) fn run(
    g: &Global,
    bundle: Option<&str>,
    from: Option<&Path>,
    minimal: bool,
    candidate: Option<&Path>,
) -> Result<Out> {
    let loc = Location::find(g);
    if !loc.installed() {
        return Err(loc.not_installed());
    }
    let provenance = install_source::status(&loc.dir);
    let selected = if minimal {
        Some(Source::Shared)
    } else if let Some(path) = from {
        let path = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()?.join(path)
        };
        Some(if path.is_file() {
            Source::Manifest {
                path,
                composition: "local".into(),
            }
        } else {
            Source::Custom { path }
        })
    } else if let Some(name) = bundle {
        if !seed::PRESETS.contains(&name) {
            return Err(
                trk_core::error::bad_args(format!("unknown install bundle {name:?}"))
                    .with_hint("run `trk install --list-bundles`"),
            );
        }
        Some(Source::Bundle {
            name: "builtin:standard@1".into(),
            composition: name.into(),
        })
    } else {
        match &provenance {
            Status::Available { source } => Some(source.clone()),
            _ => None,
        }
    };
    inspect(&loc, selected, candidate)
}

fn inspect(loc: &Location, selected: Option<Source>, candidate: Option<&Path>) -> Result<Out> {
    let provenance = install_source::status(&loc.dir);

    // Copy DB + WAL/journal under source locks. SQLite recovery, if needed,
    // touches only this disposable copy. Never call Store::open/install here.
    let snapshot = tempfile::tempdir()?;
    let database = snapshot.path().join(DB_NAME);
    super::show_snapshot::copy(&loc.db(), &database)?;
    let conn = rusqlite::Connection::open(&database)?;
    let current: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let target = trk_core::store::schema_version();
    let pending = target.saturating_sub(current);
    let populated: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name NOT GLOB 'sqlite_*')",
        [],
        |row| row.get(0),
    )?;
    let backup_required = pending > 0 && (current != 0 || populated);
    let status = if current > target {
        "newer"
    } else if pending > 0 {
        "pending"
    } else {
        "current"
    };
    let resources = match &selected {
        Some(source) => compare(&loc.dir, source)
            .unwrap_or_else(|error| Resources::empty("unavailable", Some(error.to_string()))),
        None => match &provenance {
            Status::Unavailable { reason, .. } => {
                Resources::empty("unavailable", Some(reason.clone()))
            }
            _ => Resources::empty("unknown", Some("no recorded install source".into())),
        },
    };
    let semantic = semantic::preview(&loc, &conn, selected.as_ref(), &provenance, candidate);
    let mut warnings = vec![
        "Before applying: finish sessions, stop queue writers and observers, back up the entire tracker directory and retain the old binary; restart processes with the new binary afterward.".to_owned(),
    ];
    if resources.status != "available" {
        warnings.push("Resource comparison is incomplete. Select an available source explicitly with --bundle NAME, --from MANIFEST_OR_DIR or --minimal; no source is guessed.".into());
    }
    if current > target {
        warnings.push("Database is newer than this binary supports. Upgrade the binary; do not reset or downgrade the database.".into());
    }
    warnings.push("Differing files may be local customizations or changed defaults; provenance does not record original file contents. Legacy configuration is preserved, not converted to schema 2. Resolve configuration errors (including legacy [check]) before applying install.".into());
    let command = selected
        .as_ref()
        .filter(|_| resources.status == "available" && current <= target)
        .map(|source| {
            let mut args = vec![
                "trk".to_owned(),
                "--dir".into(),
                loc.dir.to_string_lossy().into_owned(),
                "install".into(),
            ];
            match source {
                Source::Bundle { composition, .. } => {
                    args.extend(["--bundle".into(), composition.clone()])
                }
                Source::Preset { name } => args.extend(["--bundle".into(), name.clone()]),
                Source::Manifest { path, .. } | Source::Custom { path } => {
                    args.extend(["--from".into(), path.to_string_lossy().into_owned()])
                }
                Source::Shared => args.push("--minimal".into()),
            }
            args
        });
    let preserves = [
        "Existing configuration, project identity, issue data and custom resources; no implicit configuration conversion or deletion.",
        "Recorded install provenance, including unknown provenance, unless explicitly reseeding with --force.",
        "Missing built-in resource overrides stay absent on existing projects; custom directory installs add missing seed files.",
        "Only byte-for-byte recognized shipped MCP-era prompts are upgraded automatically; edited prompts are kept.",
    ];
    let refreshes = [
        "Pending SQLite migrations (with automatic backup for an existing nonempty database)",
        "Agent skill and already-installed Herdr integration",
    ];
    let data = json!({
        "read_only": true, "root": loc.root, "dir": loc.dir,
        "install_source": provenance, "selected_source": selected,
        "database": {"current_version": current, "target_version": target, "pending_migrations": pending, "status": status,
            "backup_required": backup_required, "backup_directory": loc.dir.join("backups"),
            "backup_policy": "On successful migration keep five historical automatic snapshots; failed attempts replace the pending snapshot. Manual backups are preserved."},
        "resources": resources,
        "semantic_migration": semantic,
        "apply": {"supported":true, "command": command, "preserves": preserves, "refreshes": refreshes},
        "warnings": warnings,
    });
    let mut text = format!(
        "Upgrade preview (read-only)\nproject   {}\nsource    {}\ndatabase  {current} -> {target} ({status}; {pending} pending migrations)\nbackup    {}\nresources {}",
        loc.root.display(),
        provenance,
        if backup_required {
            "automatic snapshot on apply; make a full manual backup first"
        } else {
            "no automatic snapshot needed; make a full manual backup before upgrading"
        },
        resources.status
    );
    if let Some(reason) = &resources.reason {
        text.push_str(&format!("\n          {reason}"));
    }
    for (label, paths) in [
        ("Missing seed files", &resources.missing),
        ("Added by ordinary install", &resources.added_on_install),
        (
            "Local customizations or changed defaults (kept)",
            &resources.customized,
        ),
        ("Local-only resources (kept)", &resources.local_only),
        (
            "Recognized shipped resources (upgraded on install)",
            &resources.upgrades,
        ),
    ] {
        if !paths.is_empty() {
            text.push_str(&format!("\n\n{label}:\n  {}", paths.join("\n  ")));
        }
    }
    text.push_str("\n\nSchema-2 semantic migration (explicit hash approval required):\n");
    text.push_str(&serde_json::to_string_pretty(&semantic)?);
    text.push_str("\n\nApplying ordinary install preserves:");
    for line in preserves {
        text.push_str(&format!("\n  {line}"));
    }
    text.push_str("\nRefreshes on apply:");
    for line in refreshes {
        text.push_str(&format!("\n  {line}"));
    }
    if let Some(command) = command {
        text.push_str(&format!(
            "\nApply command (argv): {}",
            serde_json::to_string(&command)?
        ));
    }
    for warning in warnings {
        text.push_str(&format!("\nwarning: {warning}"));
    }
    Ok(Out::Text(text, data))
}
