//! Machine-owned provenance of the last successful project seeding, not configuration.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use trk_core::error::Result;

pub const FILE: &str = "install-source.json";

#[derive(Clone, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Source {
    Bundle { name: String, composition: String },
    Manifest { path: PathBuf, composition: String },
    Preset { name: String },
    Custom { path: PathBuf },
    Shared,
}

#[derive(Deserialize, Serialize)]
struct Metadata {
    version: u32,
    source: Source,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Status {
    Unknown,
    Available {
        source: Source,
    },
    Unavailable {
        source: Option<Source>,
        reason: String,
    },
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bundle { name, composition } => write!(f, "bundle {name} ({composition})"),
            Self::Manifest { path, composition } => {
                write!(f, "bundle {} ({composition})", path.display())
            }
            Self::Preset { name } => write!(f, "preset {name}"),
            Self::Custom { path } => write!(f, "custom {}", path.display()),
            Self::Shared => f.write_str("shared (--minimal)"),
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unknown => f.write_str("unknown (no recorded install source)"),
            Self::Available { source } => write!(f, "{source}"),
            Self::Unavailable { source, reason } => {
                if let Some(source) = source {
                    write!(f, "{source}: ")?;
                }
                write!(f, "unavailable ({reason})")
            }
        }
    }
}

/// Read without changing project files or guessing from their contents.
pub fn status(dir: &Path) -> Status {
    let path = dir.join(FILE);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Status::Unknown,
        Err(e) => {
            return Status::Unavailable {
                source: None,
                reason: format!("cannot read {}: {e}", path.display()),
            };
        }
    };
    let metadata: Metadata = match serde_json::from_slice(&bytes) {
        Ok(metadata) => metadata,
        Err(e) => {
            return Status::Unavailable {
                source: None,
                reason: format!("invalid {}: {e}", path.display()),
            };
        }
    };
    let reason = if metadata.version != 1 {
        Some(format!(
            "unsupported install metadata version {}",
            metadata.version
        ))
    } else {
        match &metadata.source {
            Source::Bundle { name, composition }
                if name != "builtin:standard@1"
                    || !trk_core::seed::PRESETS.contains(&composition.as_str()) =>
            {
                Some(format!("unknown bundle composition {name} ({composition})"))
            }
            Source::Manifest { path, .. } if !path.is_absolute() => {
                Some("recorded bundle manifest path is not absolute".to_owned())
            }
            Source::Manifest { path, .. } => std::fs::read(path)
                .err()
                .map(|e| format!("cannot read bundle manifest {}: {e}", path.display())),
            Source::Preset { name } if !trk_core::seed::PRESETS.contains(&name.as_str()) => {
                Some(format!("unknown built-in preset {name:?}"))
            }
            Source::Custom { path } if !path.is_absolute() => {
                Some("recorded custom source path is not absolute".to_owned())
            }
            Source::Custom { path } => std::fs::read_dir(path)
                .err()
                .map(|e| format!("cannot read custom source {}: {e}", path.display())),
            _ => None,
        }
    };
    match reason {
        Some(reason) => Status::Unavailable {
            source: Some(metadata.source),
            reason,
        },
        None => Status::Available {
            source: metadata.source,
        },
    }
}

/// Publish only after config, database, skill and mod setup have all succeeded.
pub fn record(dir: &Path, source: Source) -> Result<()> {
    let metadata = Metadata { version: 1, source };
    let file = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer_pretty(file.as_file(), &metadata)?;
    file.persist(dir.join(FILE)).map_err(|e| e.error)?;
    Ok(())
}
