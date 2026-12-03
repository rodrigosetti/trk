//! Run the packaged local condition in isolated real Git repositories.
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use trk_core::config_v2::resources::{BuiltinResources, ResourceProvider};

fn condition() -> &'static str {
    BuiltinResources
        .bundle("builtin:standard@1")
        .unwrap()
        .text(Path::new("prompts/landings/local_merge.md.j2"))
        .unwrap()
        .split_once("local_condition=$(cat <<'CONDITION'\n")
        .unwrap()
        .1
        .split_once("CONDITION\n")
        .unwrap()
        .0
}

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Package test")
        .env("GIT_AUTHOR_EMAIL", "package@example.invalid")
        .env("GIT_COMMITTER_NAME", "Package test")
        .env("GIT_COMMITTER_EMAIL", "package@example.invalid")
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Repository {
    _root: tempfile::TempDir,
    primary: PathBuf,
    worktree: PathBuf,
}

impl Repository {
    fn new(conflict: bool) -> Self {
        let root = tempfile::tempdir().unwrap();
        let primary = root.path().join("primary with spaces");
        let worktree = root.path().join("issue with spaces");
        std::fs::create_dir(&primary).unwrap();
        git(&primary, &["init", "-b", "integration"]);
        std::fs::write(primary.join("shared.txt"), "initial\n").unwrap();
        git(&primary, &["add", "shared.txt"]);
        git(&primary, &["commit", "-m", "initial"]);
        git(
            &primary,
            &["worktree", "add", "-b", "issue", worktree.to_str().unwrap()],
        );
        std::fs::write(worktree.join("issue.txt"), "issue\n").unwrap();
        if conflict {
            std::fs::write(worktree.join("shared.txt"), "issue change\n").unwrap();
        }
        git(&worktree, &["add", "."]);
        git(&worktree, &["commit", "-m", "issue"]);
        std::fs::write(primary.join("base.txt"), "base\n").unwrap();
        if conflict {
            std::fs::write(primary.join("shared.txt"), "base change\n").unwrap();
        }
        git(&primary, &["add", "."]);
        git(&primary, &["commit", "-m", "base advanced"]);
        Self {
            _root: root,
            primary,
            worktree,
        }
    }

    fn land(&self, verify: &str) -> Output {
        Command::new("sh")
            .args(["-c", condition()])
            .current_dir(self._root.path())
            .env("TRK_WORKTREE", &self.worktree)
            .env("TRK_REPO", &self.primary)
            .env("TRK_BASE", "integration")
            .env("TRK_BRANCH", "issue")
            .env("TRK_VERIFY", verify)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_AUTHOR_NAME", "Package test")
            .env("GIT_AUTHOR_EMAIL", "package@example.invalid")
            .env("GIT_COMMITTER_NAME", "Package test")
            .env("GIT_COMMITTER_EMAIL", "package@example.invalid")
            .output()
            .unwrap()
    }
}

#[test]
fn integrates_and_verifies_combined_result_before_repeat_safe_fast_forward() {
    let repo = Repository::new(false);
    let result =
        repo.land("test -f base.txt && test -f issue.txt && printf verified > verification.txt");
    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        std::fs::read_to_string(repo.worktree.join("verification.txt")).unwrap(),
        "verified"
    );
    assert!(repo.primary.join("issue.txt").exists());
    assert_eq!(
        git(&repo.primary, &["rev-parse", "HEAD"]),
        git(&repo.worktree, &["rev-parse", "HEAD"])
    );
    let repeated = repo.land("");
    assert!(repeated.status.success(), "{repeated:?}");
}

#[test]
fn empty_verification_still_integrates_and_lands() {
    let repo = Repository::new(false);
    let result = repo.land("");
    assert!(result.status.success(), "{result:?}");
    assert!(repo.primary.join("issue.txt").exists());
    assert!(repo.worktree.join("base.txt").exists());
}

#[test]
fn failed_verification_including_retry_status_never_updates_primary() {
    for code in [1, 75] {
        let repo = Repository::new(false);
        let before = git(&repo.primary, &["rev-parse", "HEAD"]);
        let result = repo.land(&format!("exit {code}"));
        assert_eq!(result.status.code(), Some(1), "{result:?}");
        assert_eq!(git(&repo.primary, &["rev-parse", "HEAD"]), before);
        assert!(!repo.primary.join("issue.txt").exists());
    }
}

#[test]
fn conflicts_abort_without_running_verification_or_updating_primary() {
    let repo = Repository::new(true);
    let before = git(&repo.primary, &["rev-parse", "HEAD"]);
    let issue_before = git(&repo.worktree, &["rev-parse", "HEAD"]);
    let result = repo.land("printf forbidden > verification.txt");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(git(&repo.primary, &["rev-parse", "HEAD"]), before);
    assert_eq!(git(&repo.worktree, &["rev-parse", "HEAD"]), issue_before);
    assert!(!repo.worktree.join("verification.txt").exists());
    assert!(git(&repo.worktree, &["status", "--porcelain"]).is_empty());
}

#[test]
fn primary_checkout_on_another_branch_is_not_fast_forwarded() {
    let repo = Repository::new(false);
    git(&repo.primary, &["switch", "-c", "unrelated"]);
    let before = git(&repo.primary, &["rev-parse", "HEAD"]);
    let result = repo.land("");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(
        git(&repo.primary, &["branch", "--show-current"]),
        "unrelated"
    );
    assert_eq!(git(&repo.primary, &["rev-parse", "HEAD"]), before);
}

#[test]
fn worktree_on_another_branch_does_not_integrate_or_verify() {
    let repo = Repository::new(false);
    git(&repo.worktree, &["switch", "-c", "other-issue"]);
    let before = git(&repo.worktree, &["rev-parse", "HEAD"]);
    let result = repo.land("printf forbidden > verification.txt");
    assert_eq!(result.status.code(), Some(1), "{result:?}");
    assert_eq!(git(&repo.worktree, &["rev-parse", "HEAD"]), before);
    assert!(!repo.worktree.join("base.txt").exists());
    assert!(!repo.worktree.join("verification.txt").exists());
    assert!(!repo.primary.join("issue.txt").exists());
}
