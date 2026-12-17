//! The shared agent skill that teaches managed and unmanaged sessions to use the
//! trk CLI, installed once for the user by `trk install`.
//! Release installs link to the adjacent package; standalone builds embed a copy.
//!
//! Relative paths in `[skill]` are rooted at HOME, not at a checkout.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::config::SkillSection;
use trk_core::error::Result;

/// The skill's files, relative to its directory.
const FILES: &[(&str, &str)] = &[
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

// Exact embedded trees: v0.1.0, bec5c0a, pre-server/console 1 (928e9e0
// and 7ff7194), and 812c808. Never infer ownership from a partial match.
const LEGACY_TREES: &[&str] = &[
    "9de475eb14accdb28cb95448c4bdf592e1b1ab3bd698400a480e520374e0b2fb",
    "eb5127a6e22d54c388c33f816605e3ab5a17d1baaf608b0359a21b4828d8267a",
    "1cdc8662dbef4cab0d4b5b6485c3808b16df2802a9556e9d6a904bb1e3ea8fcb",
    "7eb08da8f463f0f563c7cc7118769a9023709aea58447430ea76f700c8408d32",
];

fn hash_file(tree: &mut Sha256, path: &str, bytes: &[u8]) {
    tree.update(path);
    tree.update([0]);
    tree.update(Sha256::digest(bytes));
}

static EMBEDDED_TREE: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let mut files = FILES.to_vec();
    files.sort_unstable_by_key(|(path, _)| *path);
    let mut tree = Sha256::new();
    for (path, content) in files {
        hash_file(&mut tree, path, content.as_bytes());
    }
    tree.finalize().into()
});

/// Hash the complete tree, not just matching files. Unexpected entry types,
/// names, extra directories and nested links can never establish ownership.
fn fingerprint(dir: &Path) -> Option<[u8; 32]> {
    let mut root = fs::read_dir(dir).ok()?;
    for _ in 0..2 {
        let entry = root.next()?.ok()?;
        match (entry.file_name().to_str()?, entry.file_type().ok()?) {
            ("SKILL.md", ty) if ty.is_file() => (),
            ("references", ty) if ty.is_dir() => (),
            _ => return None,
        }
    }
    if root.next().is_some() {
        return None;
    }
    let mut references = fs::read_dir(dir.join("references"))
        .ok()?
        .collect::<std::io::Result<Vec<_>>>()
        .ok()?;
    references.sort_unstable_by_key(fs::DirEntry::file_name);
    let mut tree = Sha256::new();
    hash_file(&mut tree, "SKILL.md", &fs::read(dir.join("SKILL.md")).ok()?);
    for entry in references {
        if !entry.file_type().ok()?.is_file() {
            return None;
        }
        let name = entry.file_name();
        let name = name.to_str()?;
        hash_file(
            &mut tree,
            &format!("references/{name}"),
            &fs::read(entry.path()).ok()?,
        );
    }
    Some(tree.finalize().into())
}

fn package_path() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?.canonicalize().ok()?;
    (executable.file_name()? == "trk").then(|| executable.with_file_name(".trk-package/skill"))
}

fn matches_embedded(dir: &Path) -> bool {
    fingerprint(dir) == Some(*EMBEDDED_TREE)
}

pub(crate) fn configured_state(root: &Path, config: &SkillSection) -> &'static str {
    if config.path.is_empty() {
        "disabled"
    } else {
        state(&root.join(&config.path), package_path().as_deref())
    }
}

fn state(dir: &Path, package: Option<&Path>) -> &'static str {
    match fs::symlink_metadata(dir) {
        Err(err) if err.kind() == ErrorKind::NotFound => "missing",
        Ok(meta) if meta.is_symlink() => match (package, fs::read_link(dir)) {
            (Some(package), Ok(target)) if target == package => {
                if matches_embedded(package) {
                    "package"
                } else if package.exists() {
                    "package-outdated"
                } else {
                    "package-missing"
                }
            }
            _ => "linked",
        },
        Ok(meta) if meta.is_dir() => match fingerprint(dir) {
            Some(hash) if hash == *EMBEDDED_TREE => "current",
            Some(hash)
                if LEGACY_TREES.contains(&data_encoding::HEXLOWER.encode(&hash).as_str()) =>
            {
                "outdated"
            }
            _ => "custom",
        },
        _ => "custom",
    }
}

fn parent(path: &Path) -> Result<&Path> {
    path.parent().ok_or_else(|| {
        trk_core::error::bad_args(format!("skill path requires a parent: {}", path.display()))
    })
}

fn replace(dir: &Path, package: Option<&Path>, existing: bool) -> Result<()> {
    let stage = tempfile::tempdir_in(parent(dir)?)?;
    let new = stage.path().join("new");
    if let Some(package) = package {
        symlink(package, &new)?;
    } else {
        for (rel, content) in FILES {
            let path = new.join(rel);
            fs::create_dir_all(parent(&path)?)?;
            fs::write(path, content)?;
        }
    }
    let previous = stage.path().join("previous");
    if existing {
        fs::rename(dir, &previous)?;
    }
    if let Err(err) = fs::rename(new, dir) {
        if existing && fs::rename(previous, dir).is_err() {
            // Do not discard the original if an outside writer prevented rollback.
            let _ = stage.keep();
        }
        return Err(err.into());
    }
    Ok(())
}

/// What installing the skill did.
pub(crate) struct Installed {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    pub data: Value,
}

/// Install or refresh the shared skill without touching Git or a workspace.
pub(crate) fn install(root: &Path, config: &SkillSection) -> Result<Installed> {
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
    fs::create_dir_all(parent(&dir)?)?;
    let lock_path = dir.with_file_name(".trk-skill-install.lock");
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)?;
    lock.lock()?;
    let package = package_path();
    let before = state(&dir, package.as_deref());
    let mut after = before;
    match before {
        "missing" | "outdated" | "current" => {
            let source = package.as_deref().filter(|path| matches_embedded(path));
            if let Some(source) = source {
                replace(&dir, Some(source), before != "missing")?;
                after = "package";
                lines.push(format!("linked {} to {}", dir.display(), source.display()));
            } else if before != "current" {
                replace(&dir, None, before != "missing")?;
                after = "current";
                lines.push(format!("installed embedded skill at {}", dir.display()));
            } else {
                lines.push(format!("already current at {}", dir.display()));
            }
        }
        "package" => lines.push(format!("already linked to package at {}", dir.display())),
        "package-outdated" | "package-missing" => warnings.push(format!(
            "{}: package skill missing or not matched to this binary; reinstall the matching package",
            dir.display()
        )),
        "linked" | "custom" => warnings.push(format!("{}: custom skill left alone", dir.display())),
        _ => unreachable!(),
    }
    let mut link_states = Vec::with_capacity(config.links.len());
    for rel in &config.links {
        let link = root.join(rel);
        match fs::symlink_metadata(&link) {
            Err(err) if err.kind() == ErrorKind::NotFound => {
                fs::create_dir_all(parent(&link)?)?;
                symlink(&dir, &link)?;
                lines.push(format!("linked {}", link.display()));
            }
            Ok(_) if fs::read_link(&link).is_ok_and(|target| target == dir) => (),
            Ok(_) => warnings.push(format!("{} exists; left alone", link.display())),
            Err(err) => return Err(err.into()),
        }
        link_states.push(json!({"path": link, "linked": link.is_symlink()}));
    }
    let data = json!({
        "path": dir,
        "state": after,
        "links": link_states,
    });
    Ok(Installed {
        lines,
        warnings,
        data,
    })
}
