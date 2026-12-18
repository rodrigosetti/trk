//! Resolved filesystem inputs. Discovery, Git and configuration precedence belong
//! to the caller; neither the store nor the plan compiler searches for a project.

use std::path::{Path, PathBuf};

pub const DB_NAME: &str = "trk.db";

/// Runtime state only. A manifest may live here, but need not.
#[derive(Debug, Clone)]
pub struct TrackerHome {
    pub dir: PathBuf,
    pub db: PathBuf,
}

impl TrackerHome {
    #[must_use]
    pub fn new(dir: PathBuf) -> Self {
        let db = dir.join(DB_NAME);
        Self { dir, db }
    }

    #[must_use]
    pub fn sessions_dir(&self) -> PathBuf {
        self.dir.join("sessions")
    }

    #[must_use]
    pub fn checks_dir(&self) -> PathBuf {
        self.dir.join("checks")
    }
}

/// Prospective paths supplied before admission. Session files are independent
/// of the cwd selected by the workflow, including for a non-Git project.
pub struct RunPaths<'a> {
    pub project_root: PathBuf,
    pub session_dir: PathBuf,
    /// Only the manifest authorized for this context, never its whole directory.
    pub configuration: Option<PathBuf>,
    pub repository: Option<RepositoryWorkspace<'a>>,
}

/// The primary checkout identifies the local repository. An issue worktree
/// and its launch directory can differ (for example, a monorepo component).
pub struct RepositoryWorkspace<'a> {
    pub primary: &'a Path,
    pub worktree: PathBuf,
    pub cwd: PathBuf,
}
