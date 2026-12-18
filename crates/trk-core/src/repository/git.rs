use std::fmt::Write as _;
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use super::Checkout;
use crate::error::{Code, Error, Result, bad_args};

impl Checkout {
    /// Resolve a path from the caller's current directory without writing Git
    /// metadata or registering a repository. Git, not the parent directory or
    /// remote, determines which worktree and common directory own the path.
    ///
    /// # Errors
    /// Reports inaccessible paths, non-worktrees and unverified Git identities.
    pub fn discover(path: &Path) -> Result<Self> {
        let selected = canonical(path)?;
        if !selected.is_dir() {
            return Err(bad_args(format!(
                "not a checkout directory: {}",
                path.display()
            )));
        }
        let tree = git(
            &selected,
            &["rev-parse", "--is-bare-repository", "--is-inside-work-tree"],
        )?;
        match tree.stdout.as_slice() {
            b"false\ntrue\n" => {}
            b"true\nfalse\n" => {
                return Err(bad_args(format!(
                    "bare Git repository has no checkout: {}",
                    path.display()
                )));
            }
            _ => {
                return Err(bad_args(format!(
                    "not inside a Git worktree: {}",
                    path.display()
                )));
            }
        }
        let root = git_path(&selected, "--show-toplevel")?;
        let common = git_path(&root, "--git-common-dir")?;
        let git_dir = git_path(&root, "--absolute-git-dir")?;
        let primary = if git_dir == common {
            root
        } else {
            // Git's first record describes the main checkout for a normal
            // layout. An external common directory (e.g. a submodule) can
            // instead name its worktree through the primary's core.worktree.
            let listing = git(&root, &["worktree", "list", "--porcelain", "-z"])?;
            let primary = listing.stdout.split(|b| *b == 0).next().unwrap_or_default();
            let primary = primary.strip_prefix(b"worktree ").ok_or_else(|| {
                bad_args(format!(
                    "Git did not identify the primary checkout for {}",
                    path.display()
                ))
            })?;
            let primary = canonical(Path::new(utf8(primary)?));
            match primary {
                Ok(primary) if is_primary(&primary, &common) => primary,
                _ => {
                    let output = git(&common, &["--git-dir=.", "rev-parse", "--show-toplevel"]);
                    match output.and_then(|output| output_path(&output.stdout)) {
                        Ok(primary) if is_primary(&primary, &common) => primary,
                        _ => {
                            return Err(bad_args(format!(
                                "Git could not verify the primary checkout for {}",
                                path.display()
                            )));
                        }
                    }
                }
            }
        };
        let git_identity = identity(&common)?;
        Ok(Self {
            primary_root: path_text(primary)?,
            git_common_dir: path_text(common)?,
            git_identity,
        })
    }

    /// A stored association must still identify this exact primary checkout.
    ///
    /// # Errors
    /// Reports a missing checkout or a change to its paths or physical identity.
    pub fn require_available(&self) -> Result<()> {
        if Self::discover(Path::new(&self.primary_root)).is_ok_and(|found| found == *self) {
            return Ok(());
        }
        Err(self.unavailable())
    }

    /// Configuration discovery must not start Git or run probes. Check the
    /// primary's directory (or submodule gitfile) against the saved identity.
    /// Actual launch still requires full Git discovery.
    ///
    /// # Errors
    /// Reports unreadable, malformed or changed checkout metadata.
    pub fn check_metadata(&self) -> Result<()> {
        let primary = Path::new(&self.primary_root);
        let marker = primary.join(".git");
        let directory = if marker.is_file() {
            let contents = fs::read_to_string(&marker).map_err(|_| self.unavailable())?;
            let target = contents
                .strip_prefix("gitdir: ")
                .ok_or_else(|| self.unavailable())?;
            primary.join(target.trim_end_matches(['\n', '\r']))
        } else {
            marker
        };
        let common = Path::new(&self.git_common_dir);
        if primary.canonicalize().is_ok_and(|root| root == primary)
            && directory.canonicalize().is_ok_and(|dir| dir == common)
            && identity(common).is_ok_and(|current| current == self.git_identity)
        {
            Ok(())
        } else {
            Err(self.unavailable())
        }
    }

    fn unavailable(&self) -> Error {
        Error::new(
            Code::InvalidState,
            format!(
                "recorded checkout is missing or has changed: {}",
                self.primary_root
            ),
        )
        .with_hint("restore the checkout or use `trk repo move OLD_PATH NEW_PATH` after moving it")
    }
}

pub(super) fn identity(common: &Path) -> std::io::Result<String> {
    let metadata = fs::metadata(common)?;
    let mut git_identity = format!("{}:{}", metadata.dev(), metadata.ino());
    // Birth time, where supported, distinguishes an inode reused after
    // deletion. Unlike ctime it survives a rename on the same filesystem.
    if let Ok(birth) = metadata.created() {
        use std::time::UNIX_EPOCH;
        let (sign, elapsed) = match birth.duration_since(UNIX_EPOCH) {
            Ok(elapsed) => ("", elapsed),
            Err(error) => ("-", error.duration()),
        };
        let _ = write!(
            git_identity,
            ":{sign}{}.{:09}",
            elapsed.as_secs(),
            elapsed.subsec_nanos()
        );
    }
    Ok(git_identity)
}

fn canonical(path: &Path) -> Result<PathBuf> {
    fs::canonicalize(path).map_err(|error| {
        let message = format!("cannot resolve checkout path {}: {error}", path.display());
        if error.kind() == ErrorKind::NotFound {
            Error::new(Code::NotFound, message)
        } else {
            bad_args(message)
        }
    })
}

fn utf8(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes).map_err(|_| bad_args("checkout paths must be UTF-8"))
}

fn path_text(path: PathBuf) -> Result<String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| bad_args("checkout paths must be UTF-8"))
}

fn is_primary(root: &Path, common: &Path) -> bool {
    git_path(root, "--show-toplevel").is_ok_and(|path| path == root)
        && git_path(root, "--absolute-git-dir").is_ok_and(|path| path == common)
        && git_path(root, "--git-common-dir").is_ok_and(|path| path == common)
}

fn git_path(dir: &Path, arg: &str) -> Result<PathBuf> {
    output_path(&git(dir, &["rev-parse", "--path-format=absolute", arg])?.stdout)
}

fn output_path(stdout: &[u8]) -> Result<PathBuf> {
    let path = utf8(stdout.strip_suffix(b"\n").unwrap_or(stdout))?;
    if !Path::new(path).is_absolute() {
        return Err(bad_args("Git did not report an absolute checkout path"));
    }
    canonical(Path::new(path))
}

fn git(dir: &Path, args: &[&str]) -> Result<Output> {
    let mut command = Command::new("git");
    // These overrides describe the invoking Git process, not the selected path.
    for key in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_IMPLICIT_WORK_TREE",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(key);
    }
    let output = command.arg("-C").arg(dir).args(args).output()?;
    if !output.status.success() {
        return Err(bad_args(format!(
            "Git could not resolve checkout at {}: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr).trim_end(),
        )));
    }
    Ok(output)
}
