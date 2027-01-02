//! Adoption never switches a checkout. Only `prepare` may fetch objects or
//! create a linked checkout, after the caller has recorded its intent.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path};
use std::process::Command;

use serde_json::{Value, json};
use trk_core::error::{Code, Error, Result, bad_args};

use crate::run::{WorktreePlan, select_worktree, verify_linked_worktree};

const REUSE: &str = "reuse";
const FETCH: &str = "fetch";

#[derive(PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) head: String,
    pub(super) action: String,
}

fn git(dir: &Path) -> Command {
    let mut cmd = crate::env::git_command(dir);
    // In particular, status must not refresh the index, start a monitor or
    // silently fetch missing objects in a partial clone during preview.
    cmd.env_remove("GIT_NAMESPACE")
        .env_remove("GIT_SHALLOW_FILE")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .args([
            "--no-optional-locks",
            "--no-replace-objects",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "submodule.recurse=false",
        ]);
    cmd
}

fn output(cmd: &mut Command, operation: &str) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            format!(
                "{operation}: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(out.stdout)
}

fn text(bytes: &[u8]) -> Result<&str> {
    std::str::from_utf8(bytes.strip_suffix(b"\n").unwrap_or(bytes))
        .map_err(|_| Error::new(Code::InvalidState, "Git returned a non-UTF-8 reference"))
}

/// Check the closest existing ancestor as well as the leaf. A missing target
/// beneath a symlink is not a fresh workspace at the recorded path.
fn workspace_exists(primary: &Path, path: &Path) -> Result<bool> {
    let unsafe_path = || {
        Error::new(Code::InvalidState, format!(
        "unsafe adoption workspace path: {}", path.display()
    )).with_hint("choose a dedicated worktree directory outside the primary checkout without symlinks or parent traversal")
    };
    if !path.is_absolute()
        || path.starts_with(primary)
        || path.components().any(|component| {
            component == Component::ParentDir
                || component
                    .as_os_str()
                    .as_bytes()
                    .eq_ignore_ascii_case(b".git")
        })
    {
        return Err(unsafe_path());
    }
    for parent in path.ancestors() {
        match fs::symlink_metadata(parent) {
            Ok(meta) if meta.is_dir() && fs::canonicalize(parent)? == parent => {
                if parent != path {
                    return Ok(false);
                }
                if fs::symlink_metadata(path.join(".git")).is_ok_and(|marker| marker.is_file()) {
                    return Ok(true);
                }
                return Err(Error::new(
                    Code::InvalidState,
                    format!(
                        "occupied workspace at {} is not a linked checkout",
                        path.display()
                    ),
                )
                .with_hint("inspect the existing directory manually; trk will not replace it"));
            }
            Ok(_) => return Err(unsafe_path()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.into()),
        }
    }
    Err(unsafe_path())
}

/// A stale (even detached or prunable) registration still reserves its path.
pub(super) fn require_removed(primary: &Path, path: &Path) -> Result<()> {
    if workspace_exists(primary, path)?
        || output(
            git(primary).args(["worktree", "list", "--porcelain", "-z"]),
            "cannot verify removal of the previous workspace",
        )?
        .split(|b| *b == 0)
        .filter_map(|field| field.strip_prefix(b"worktree "))
        .any(|registered| Path::new(OsStr::from_bytes(registered)) == path)
    {
        return Err(Error::new(
            Code::InvalidState,
            format!(
                "previous workspace still exists or is registered: {}",
                path.display()
            ),
        )
        .with_hint(
            "inspect and preserve the existing checkout; trk will not overwrite or prune it",
        ));
    }
    Ok(())
}

fn clean(path: &Path) -> Result<bool> {
    Ok(output(
        git(path).args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ]),
        "cannot inspect workspace changes",
    )?
    .is_empty())
}

pub(super) fn inspect(primary: &Path, current: &Path, id: &str) -> Result<Value> {
    if !workspace_exists(primary, current)? {
        return Ok(
            json!({"path": current, "exists": false, "branch": null, "head": null, "clean": null}),
        );
    }
    let reference = output(
        git(current).args(["symbolic-ref", "HEAD"]),
        "cannot identify current workspace branch",
    )?;
    let branch = text(&reference)?
        .strip_prefix("refs/heads/")
        .ok_or_else(|| {
            Error::new(
                Code::InvalidState,
                "current workspace is not on a local branch",
            )
        })?;
    verify_linked_worktree(primary, current, id, branch)?;
    let head = output(
        git(current).args(["rev-parse", "--verify", "HEAD^{commit}"]),
        "cannot resolve current workspace HEAD",
    )?;
    Ok(
        json!({"path": current, "exists": true, "branch": branch, "head": text(&head)?, "clean": clean(current)?}),
    )
}

fn require_index(path: &Path) -> Result<()> {
    // A registered worktree can be left by an interrupted checkout.
    let index = output(
        git(path).args(["rev-parse", "--path-format=absolute", "--git-path", "index"]),
        "cannot locate workspace index",
    )?;
    let index = OsStr::from_bytes(index.strip_suffix(b"\n").unwrap_or(&index));
    if fs::symlink_metadata(index).is_ok_and(|meta| meta.is_file()) {
        return Ok(());
    }
    Err(Error::new(
        Code::InvalidState,
        format!("incomplete adoption workspace at {}", path.display()),
    )
    .with_detail("path", json!(path)))
}

fn require_checkout(path: &Path) -> Result<()> {
    require_index(path)?;
    // Status alone misses paths marked skip-worktree or assume-unchanged.
    if clean(path)?
        && output(
            git(path).args(["ls-files", "-v", "-z"]),
            "cannot inspect workspace index",
        )?
        .split(|b| *b == 0)
        .all(|entry| entry.is_empty() || entry.starts_with(b"H "))
    {
        return Ok(());
    }
    Err(Error::new(Code::InvalidState, format!("dirty or incomplete adoption workspace at {}", path.display()))
        .with_detail("path", json!(path))
        .with_hint("inspect the workspace and preserve any changes before retrying; trk will not reset or replace it"))
}

fn check_head(branch: &str, head: &str, expected: &str) -> Result<()> {
    if head != expected {
        return Err(Error::new(Code::InvalidState, format!(
            "branch {branch} head {head} differs from target head {expected}"
        )).with_detail("branch", branch).with_detail("branch_head", head).with_detail("target_head", expected)
            .with_hint("inspect the branch and target, reconcile any differences manually, then preview adoption again"));
    }
    Ok(())
}

/// Resolve an exact, direct local ref, not a tag, revision expression, remote
/// tracking ref, symbolic alias or another branch under the same prefix.
fn source(primary: &Path, branch: &str, target_head: Option<&str>) -> Result<Plan> {
    let reference = format!("refs/heads/{branch}");
    let refs = output(
        git(primary).args([
            "for-each-ref",
            "--format=%(refname)%00%(objectname)%00%(objecttype)%00%(symref)",
            &reference,
        ]),
        "cannot resolve local branch",
    )?;
    for line in text(&refs)?.lines() {
        let mut fields = line.split('\0');
        if fields.next() != Some(reference.as_str()) {
            continue;
        }
        let head = fields.next().unwrap_or_default();
        if fields.next() != Some("commit") || fields.next() != Some("") {
            return Err(bad_args(format!(
                "{branch} is not a direct local branch at a commit"
            )));
        }
        if let Some(expected) = target_head {
            check_head(branch, head, expected)?;
        }
        return Ok(Plan {
            head: head.into(),
            action: "prepare".into(),
        });
    }
    let Some(expected) = target_head else {
        return Err(Error::new(
            Code::NotFound,
            format!("local branch {branch} not found in the selected repository"),
        )
        .with_hint(
            "restore the existing local branch or select a delivery target before adopting",
        ));
    };
    // A provider may retain the last commit of a deleted branch. Only an
    // exact advertised origin ref can justify creating a new local branch.
    let out = git(primary)
        .args(["ls-remote", "--refs", "origin", &reference])
        .output()?;
    if !out.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            format!("cannot read branch {branch} from origin"),
        )
        .with_hint("check the selected repository's origin and Git credentials, then retry"));
    }
    let head = text(&out.stdout)?
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(oid, name)| (name == reference).then_some(oid))
        .ok_or_else(|| {
            Error::new(
                Code::NotFound,
                format!("target branch {branch} is missing from origin"),
            )
        })?;
    check_head(branch, head, expected)?;
    Ok(Plan {
        head: head.into(),
        action: FETCH.into(),
    })
}

/// Local checks only: never fetch or create a checkout during dispatch.
/// Only a replacement continuing the original session may keep dirty work.
pub(super) fn recheck(
    primary: &Path,
    target: &Path,
    branch: &str,
    id: &str,
    expected_head: Option<&str>,
    require_clean: bool,
) -> Result<String> {
    if !workspace_exists(primary, target)? {
        return Err(Error::new(
            Code::InvalidState,
            "adopted workspace is missing",
        ));
    }
    verify_linked_worktree(primary, target, id, branch)?;
    if require_clean {
        require_checkout(target)?;
    } else {
        require_index(target)?;
    }
    let head = source(primary, branch, None)?.head;
    if let Some(accepted) = expected_head {
        check_head(branch, &head, accepted)?;
    }
    Ok(head)
}

pub(super) fn plan(
    primary: &Path,
    target: &Path,
    branch: &str,
    target_head: Option<&str>,
    allow_reuse: bool,
    id: &str,
) -> Result<Plan> {
    let name = git(primary)
        .args(["check-ref-format", "--branch", branch])
        .output()?;
    if !name.status.success() || text(&name.stdout)? != branch || branch == "@" {
        return Err(bad_args(format!("invalid adoption branch {branch:?}")));
    }
    let exists = workspace_exists(primary, target)?;
    if exists {
        verify_linked_worktree(primary, target, id, branch)?;
        if !allow_reuse {
            return Err(Error::new(
                Code::InvalidState,
                format!(
                    "branch {branch} is already checked out at {}",
                    target.display()
                ),
            )
            .with_detail("registered_path", json!(target))
            .with_hint("resolve the existing checkout manually; trk will not borrow or move it"));
        }
        require_checkout(target)?;
    } else if !matches!(
        select_worktree(primary, target, id, branch)?,
        WorktreePlan::Create
    ) {
        return Err(Error::new(
            Code::InvalidState,
            "adoption target changed during inspection",
        ));
    }
    let mut proposed = source(primary, branch, target_head)?;
    if exists {
        if proposed.action == FETCH {
            return Err(Error::new(
                Code::InvalidState,
                format!("local branch {branch} disappeared from the prepared workspace"),
            ));
        }
        proposed.action = REUSE.into();
    }
    Ok(proposed)
}

pub(super) fn prepare(
    primary: &Path,
    target: &Path,
    branch: &str,
    proposed: &Plan,
    id: &str,
) -> Result<()> {
    let fetch = proposed.action == FETCH;
    let reuse = proposed.action == REUSE;
    if plan(
        primary,
        target,
        branch,
        fetch.then_some(proposed.head.as_str()),
        reuse,
        id,
    )? != *proposed
    {
        return Err(Error::new(
            Code::InvalidState,
            "adoption branch or workspace changed before preparation",
        )
        .with_hint("preview adoption again before retrying"));
    }
    if reuse {
        return Ok(());
    }
    let mut add = git(primary);
    add.args(["worktree", "add", "--no-guess-remote"]);
    if fetch {
        // Pin the object just advertised by the branch. Do not update
        // FETCH_HEAD, remote-tracking refs, tags or existing local branches.
        let fetched = git(primary)
            .args([
                "fetch",
                "--no-write-fetch-head",
                "--no-tags",
                "--no-prune",
                "--no-prune-tags",
                "--no-recurse-submodules",
                "--no-auto-maintenance",
                "--refmap=",
                "origin",
                &proposed.head,
            ])
            .output()?;
        if !fetched.status.success() {
            return Err(Error::new(
                Code::InvalidState,
                format!(
                    "cannot fetch target branch {branch} at {} from origin",
                    proposed.head
                ),
            )
            .with_hint(
                "check origin access and preview the target again; its branch may have changed",
            ));
        }
        add.args(["--no-track", "-b", branch, "--"])
            .arg(target)
            .arg(&proposed.head);
    } else {
        add.arg("--").arg(target).arg(branch);
    }
    // The origin lookup and fetch can outlive a concurrent filesystem
    // change. In particular Git itself accepts an existing empty directory.
    if workspace_exists(primary, target)? {
        return Err(Error::new(
            Code::InvalidState,
            format!("adoption target {} is now occupied", target.display()),
        ));
    }
    output(&mut add, "cannot prepare adoption workspace")?;
    Ok(())
}
