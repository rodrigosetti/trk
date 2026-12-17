//! Config-only migration: validate first, durably prepare recovery, atomically publish.
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use serde_json::{Value, json};
use trk_core::error::{Result, bad_args};

use super::semantic::digest;
use crate::Global;
use crate::env::Location;
use crate::install_source::Source;
use crate::render::Out;

fn publish(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| bad_args("migration file requires a parent directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

pub(in crate::commands) fn apply(
    g: &Global,
    report_path: &Path,
    accept: Option<&str>,
) -> Result<Out> {
    let report: Value = serde_json::from_slice(&fs::read(report_path)?)?;
    let mut artifact = report["data"]["semantic_migration"].clone();
    let hash = artifact["identities"]["artifact_sha256"]
        .as_str()
        .ok_or_else(|| bad_args("apply requires the whole JSON preview envelope"))?
        .to_owned();
    if accept != Some(hash.as_str()) {
        return Err(bad_args(
            "explicit --accept of the reviewed artifact SHA256 is required",
        ));
    }
    artifact["identities"]
        .as_object_mut()
        .ok_or_else(|| bad_args("preview lacks migration identities"))?
        .remove("artifact_sha256");
    if digest(&serde_json::to_vec(&artifact)?) != hash {
        return Err(bad_args(
            "review artifact was changed; generate and review a fresh preview",
        ));
    }
    let loc = Location::find(g)?;
    if !loc.installed() {
        return Err(loc.not_installed());
    }
    crate::schema2::Schema2::validate_versions(&trk_core::config::ConfigDir::new(&loc.home.dir))?;
    super::super::show_snapshot::check_upgrade(&loc.home.db)?;
    if report["data"]["dir"] != json!(loc.home.dir) || report["data"]["home"] != json!(loc.home.dir)
    {
        return Err(bad_args("preview belongs to another tracker home"));
    }
    if artifact["selected_source"].is_null() {
        return Err(bad_args(
            "unknown source: preview again with --bundle, --from or --minimal explicitly",
        ));
    }
    if artifact["artifact_version"] != 1
        || artifact["status"] != "review_required"
        || artifact["candidate"]["diagnostics"]
            .as_array()
            .is_none_or(|d| !d.is_empty())
        || artifact["types"].as_array().is_none_or(|types| {
            types.iter().any(|t| {
                t["new"]["status"] != "available"
                    || (t["old"]["status"] != "available"
                        && (t["configured"] == true
                            || t["persisted_count"].as_u64().is_some_and(|n| n > 0)
                            || t["type"] == artifact["default_type"]["old"])
                        && artifact["candidate"]["input"].is_null())
            })
        })
    {
        return Err(bad_args(
            "unresolved migration diagnostics or mappings; provide an explicit candidate and review a fresh preview",
        ));
    }
    let after = artifact["candidate"]["config_toml"]
        .as_str()
        .ok_or_else(|| bad_args("preview has no candidate configuration"))?;
    let config = loc.home.dir.join("config.toml");
    if !fs::symlink_metadata(&config)?.file_type().is_file() {
        return Err(bad_args(
            "migration requires a regular, non-symlink config.toml",
        ));
    }
    // Lock the directory inode, which survives config replacement. Serializes
    // semantic applies without creating a lock file on a refused application.
    let directory = File::open(&loc.home.dir)?;
    match directory.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => {
            return Err(bad_args("another migration holds the tracker home lock"));
        }
        Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
    }
    let recovery = loc.home.dir.join("migrations").join(&hash);
    let journal_path = recovery.join("journal.json");
    let before = fs::read(&config)?;
    let before_hash = artifact["identities"]["files"][config.to_string_lossy().as_ref()]["sha256"]
        .as_str()
        .ok_or_else(|| bad_args("preview lacks original config identity"))?;
    let journal = json!({"artifact_sha256":hash,"before_sha256":before_hash,"after_sha256":digest(after.as_bytes())});
    let prepared = journal_path.exists();
    if prepared {
        let saved: Value = serde_json::from_slice(&fs::read(&journal_path)?)?;
        if saved != journal
            || digest(&fs::read(recovery.join("config.before"))?) != before_hash
            || fs::read(recovery.join("config.after"))? != after.as_bytes()
        {
            return Err(bad_args(
                "migration recovery files changed; restore from a verified backup",
            ));
        }
        if before == after.as_bytes() {
            directory.sync_all()?;
            return Ok(Out::Text(
                "Reviewed migration already applied; resources and history preserved".into(),
                json!({"applied":true,"repeated":true,"artifact_sha256":hash,"recovery":recovery}),
            ));
        }
    }
    if digest(&before) != before_hash {
        return Err(bad_args(
            "stale preview: config changed; generate and review a fresh preview",
        ));
    }
    let selected: Option<Source> = serde_json::from_value(artifact["selected_source"].clone())?;
    let candidate = artifact["candidate"]["input"]["path"]
        .as_str()
        .map(Path::new);
    let Out::Text(_, fresh) = super::inspect(&loc, selected.as_ref(), candidate)? else {
        unreachable!("upgrade preview is text and JSON")
    };
    if fresh["semantic_migration"]["identities"]["artifact_sha256"] != hash {
        return Err(bad_args(
            "stale preview: reviewed inputs changed; generate and review a fresh preview",
        ));
    }
    super::super::show_snapshot::check_upgrade(&loc.home.db)?;
    // Configuration publication never removes or rewrites custom resources.
    if !prepared {
        fs::create_dir_all(&recovery)?;
        File::open(loc.home.dir.join("migrations"))?.sync_all()?;
        directory.sync_all()?;
        publish(&recovery.join("config.before"), &before)?;
        publish(&recovery.join("config.after"), after.as_bytes())?;
        publish(&journal_path, &serde_json::to_vec(&journal)?)?;
    }
    // Catch ordinary config edits made while preview compilation was running.
    if fs::read(&config)? != before {
        return Err(bad_args(
            "config changed during migration; no replacement made",
        ));
    }
    publish(&config, after.as_bytes())?;
    Ok(Out::Text(
        "Reviewed migration applied; resources, issues and live session plans preserved".into(),
        json!({"applied":true,"repeated":false,"artifact_sha256":hash,"recovery":recovery}),
    ))
}
