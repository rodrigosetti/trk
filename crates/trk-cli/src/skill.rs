//! The shared agent skill that teaches managed and unmanaged sessions to use the
//! trk CLI, installed by `trk install` and at managed launch working directories.
//! Embedded files keep the skill matched to the installed binary.
//!
//! Its directory and symlinks come from `[skill]`. In a git repository these
//! paths are added to `.git/info/exclude` to keep generated copies out of commits.

use std::path::Path;

use serde_json::{Value, json};
use trk_core::config::SkillSection;
use trk_core::error::Result;

use crate::env::git_exclude;

/// The skill's files, relative to its directory.
pub const FILES: &[(&str, &str)] = &[
    ("SKILL.md", include_str!("../../../skills/trk/SKILL.md")),
    (
        "references/reference.md",
        include_str!("../../../skills/trk/references/reference.md"),
    ),
    (
        "references/tracking.md",
        include_str!("../../../skills/trk/references/tracking.md"),
    ),
    (
        "references/waiting.md",
        include_str!("../../../skills/trk/references/waiting.md"),
    ),
    (
        "references/queue.md",
        include_str!("../../../skills/trk/references/queue.md"),
    ),
    (
        "references/sessions.md",
        include_str!("../../../skills/trk/references/sessions.md"),
    ),
    (
        "references/recovery.md",
        include_str!("../../../skills/trk/references/recovery.md"),
    ),
    (
        "references/installation.md",
        include_str!("../../../skills/trk/references/installation.md"),
    ),
    (
        "references/configuration.md",
        include_str!("../../../skills/trk/references/configuration.md"),
    ),
    (
        "references/cleanup.md",
        include_str!("../../../skills/trk/references/cleanup.md"),
    ),
];

/// No locations are active when the skill is disabled.
pub fn paths(config: &SkillSection) -> impl Iterator<Item = &str> {
    std::iter::once(config.path.as_str())
        .chain(config.links.iter().map(String::as_str))
        .filter(|_| !config.path.is_empty())
}

pub fn configured_state(root: &Path, config: &SkillSection) -> &'static str {
    if config.path.is_empty() {
        "disabled"
    } else {
        state(&root.join(&config.path))
    }
}

/// "missing", "current", "outdated" or "linked" (a symlink, e.g. a development copy).
pub fn state(dir: &Path) -> &'static str {
    if dir.is_symlink() {
        return "linked";
    }
    if !dir.join("SKILL.md").exists() {
        return "missing";
    }
    let current = FILES
        .iter()
        .all(|(rel, content)| std::fs::read_to_string(dir.join(rel)).is_ok_and(|s| s == *content));
    if current { "current" } else { "outdated" }
}

fn write_files(dir: &Path) -> Result<()> {
    let mut tmp_name = dir.file_name().unwrap().to_os_string();
    tmp_name.push(".new");
    let tmp = dir.with_file_name(tmp_name);
    let _ = std::fs::remove_dir_all(&tmp);
    for (rel, content) in FILES {
        let p = tmp.join(rel);
        std::fs::create_dir_all(p.parent().unwrap())?;
        std::fs::write(&p, content)?;
    }
    if dir.exists() {
        std::fs::remove_dir_all(dir)?;
    }
    std::fs::rename(&tmp, dir)?;
    Ok(())
}

/// What installing the skill did.
pub struct Installed {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    pub data: Value,
}

/// Install or refresh the skill in the project at `root`.
pub fn install(root: &Path, is_git: bool, config: &SkillSection) -> Result<Installed> {
    let mut lines = vec![];
    let mut warnings: Vec<String> = vec![];
    if config.path.is_empty() {
        return Ok(Installed {
            lines: vec!["disabled".into()],
            warnings,
            data: json!({"path": null, "state": "disabled", "links": []}),
        });
    }
    let dir = root.join(&config.path);
    std::fs::create_dir_all(dir.parent().unwrap())?;
    let lock_path = dir.with_file_name(".trk-skill-install.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    lock.lock()?;
    if dir.is_symlink() {
        lines.push(format!(
            "{} is a symlink (a development copy?); left alone",
            dir.display()
        ));
    } else {
        let before = state(&dir);
        if before != "current" {
            write_files(&dir)?;
        }
        lines.push(match before {
            "current" => format!("already current at {}", dir.display()),
            "missing" => format!("installed at {}", dir.display()),
            _ => format!("updated at {}", dir.display()),
        });
    }
    let mut links = Vec::with_capacity(config.links.len());
    for rel in &config.links {
        let link = root.join(rel);
        if link.is_symlink() || !link.exists() {
            std::fs::create_dir_all(link.parent().unwrap())?;
            if link.is_symlink() {
                std::fs::remove_file(&link)?;
            }
            std::os::unix::fs::symlink(&dir, &link)?;
            lines.push(format!("linked {}", link.display()));
        } else {
            warnings.push(format!(
                "{} exists and is not a symlink; left alone",
                link.display()
            ));
        }
        links.push(json!({"path": link, "linked": link.is_symlink()}));
    }
    if is_git {
        if let Ok(relative) = lock_path.strip_prefix(root) {
            git_exclude(root, &format!("/{}", relative.display()))?;
        }
        for rel in paths(config) {
            // Paths outside the project cannot be tracked or excluded here.
            let full = root.join(rel);
            let Ok(relative) = full.strip_prefix(root) else {
                continue;
            };
            git_exclude(root, &format!("/{}", relative.display()))?;
        }
    }
    let data = json!({
        "path": dir,
        "state": state(&dir),
        "links": links,
    });
    Ok(Installed {
        lines,
        warnings,
        data,
    })
}
