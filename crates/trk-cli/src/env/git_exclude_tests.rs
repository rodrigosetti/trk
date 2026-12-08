use super::*;
use std::fs::{self, OpenOptions};
use std::process::{Child, Stdio};
use std::time::{Duration, Instant};

fn repository() -> tempfile::TempDir {
    let temp = tempfile::tempdir().unwrap();
    assert!(git(temp.path(), &["init", "-q", "-b", "main"]).is_some());
    assert!(
        git(
            temp.path(),
            &[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.test",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "initial"
            ]
        )
        .is_some()
    );
    temp
}

#[test]
fn preserves_bytes_anchoring_idempotence_and_missing_file() {
    let repo = repository();
    let root = repo.path();
    let exclude = exclude_file(root).unwrap();
    let original =
        b"# user comment: \xff\n/.claude/\n/.omp/\n!keep\n/duplicate\r\nlast-without-newline";
    fs::write(&exclude, original).unwrap();
    git_exclude(root, "/duplicate").unwrap();
    assert_eq!(fs::read(&exclude).unwrap(), original);
    git_exclude(root, "root/").unwrap();
    let sub = root.join("nested/project");
    fs::create_dir_all(&sub).unwrap();
    git_exclude(&sub, "/generated/").unwrap();
    git_exclude(&sub, "generated/").unwrap();
    let mut expected = original.to_vec();
    expected.extend_from_slice(b"\n/root/\n/nested/project/generated/\n");
    assert_eq!(fs::read(&exclude).unwrap(), expected);
    fs::remove_file(&exclude).unwrap();
    git_exclude(root, "/missing/").unwrap();
    assert_eq!(fs::read(&exclude).unwrap(), b"/missing/\n");
    fs::remove_dir_all(exclude.parent().unwrap()).unwrap();
    git_exclude(root, "missing-info/").unwrap();
    assert_eq!(fs::read(&exclude).unwrap(), b"/missing-info/\n");
}

#[test]
fn reports_read_and_lock_errors_without_replacing_content() {
    let repo = repository();
    let exclude = exclude_file(repo.path()).unwrap();
    fs::remove_file(&exclude).unwrap();
    fs::create_dir(&exclude).unwrap();
    fs::write(exclude.join("user-data"), b"preserve me").unwrap();
    assert!(git_exclude(repo.path(), "generated").is_err());
    assert_eq!(fs::read(exclude.join("user-data")).unwrap(), b"preserve me");
    fs::remove_dir_all(&exclude).unwrap();
    fs::write(&exclude, b"# user entries\n/.claude/\n/.omp/\n").unwrap();
    let before = fs::read(&exclude).unwrap();
    let lock = exclude.parent().unwrap().join("exclude.trk.lock");
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert!(git_exclude(repo.path(), "generated").is_err());
    assert_eq!(fs::read(&exclude).unwrap(), before);
}

fn until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !predicate() {
        assert!(Instant::now() < deadline, "child process deadline exceeded");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn reports_publication_failure_without_losing_entries() {
    use std::os::unix::fs::PermissionsExt;

    let repo = repository();
    let exclude = exclude_file(repo.path()).unwrap();
    let original = b"# user entries\n/.claude/\n/.omp/\n";
    fs::write(&exclude, original).unwrap();
    let parent = exclude.parent().unwrap();
    fs::write(parent.join("exclude.trk.lock"), b"").unwrap();
    let permissions = fs::metadata(parent).unwrap().permissions();
    fs::set_permissions(parent, fs::Permissions::from_mode(0o500)).unwrap();
    let result = git_exclude(repo.path(), "generated");
    // Restore before asserting so a failed regression still cleans up its fixture.
    fs::set_permissions(parent, permissions).unwrap();
    assert!(
        result.is_err(),
        "publication into a read-only directory succeeded"
    );
    assert_eq!(fs::read(&exclude).unwrap(), original);
}
// Children are always reaped, including assertion failures while the lock is held.
struct Children(Vec<Child>);
impl Drop for Children {
    fn drop(&mut self) {
        for child in &mut self.0 {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn exclude_process_child() {
    let Some(root) = std::env::var_os("TRK_TEST_EXCLUDE_ROOT") else {
        return;
    };
    let ready = PathBuf::from(std::env::var_os("TRK_TEST_EXCLUDE_READY").unwrap());
    let start = PathBuf::from(std::env::var_os("TRK_TEST_EXCLUDE_START").unwrap());
    fs::write(ready, b"ready").unwrap();
    until(|| start.exists());
    git_exclude(
        Path::new(&root),
        &std::env::var("TRK_TEST_EXCLUDE_PATTERN").unwrap(),
    )
    .unwrap();
}

#[test]
fn serializes_processes_across_worktrees_and_preserves_distinct_and_duplicate_entries() {
    let repo = repository();
    let root = repo.path();
    let left = root.join("left");
    let right = root.join("right");
    for (name, path) in [("left", &left), ("right", &right)] {
        assert!(
            git(
                root,
                &["worktree", "add", "-q", "-b", name, path.to_str().unwrap()]
            )
            .is_some()
        );
    }
    let exclude = exclude_file(root).unwrap().canonicalize().unwrap();
    assert_eq!(
        exclude_file(&left).unwrap().canonicalize().unwrap(),
        exclude
    );
    assert_eq!(
        exclude_file(&right).unwrap().canonicalize().unwrap(),
        exclude
    );
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(exclude.parent().unwrap().join("exclude.trk.lock"))
        .unwrap();
    lock.lock().unwrap();
    let original = b"# local user exclusions\n/.claude/\n/.omp/\nunterminated";
    fs::write(&exclude, original).unwrap();
    let start = root.join("start");
    let mut children = Children(Vec::new());
    let patterns = [
        (&left, "one/"),
        (&right, "two/"),
        (&left, "duplicate/"),
        (&right, "duplicate/"),
    ];
    for (index, (cwd, pattern)) in patterns.iter().enumerate() {
        children.0.push(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "env::git_exclude_tests::exclude_process_child",
                    "--nocapture",
                ])
                .env("TRK_TEST_EXCLUDE_ROOT", cwd)
                .env("TRK_TEST_EXCLUDE_PATTERN", pattern)
                .env(
                    "TRK_TEST_EXCLUDE_READY",
                    root.join(format!("ready-{index}")),
                )
                .env("TRK_TEST_EXCLUDE_START", &start)
                .stdin(Stdio::null())
                .spawn()
                .unwrap(),
        );
    }
    until(|| (0..patterns.len()).all(|index| root.join(format!("ready-{index}")).exists()));
    fs::write(&start, b"start").unwrap();
    // Every child must block behind the shared transaction lock, not merely
    // lock its own checkout or the inode that atomic publication will replace.
    std::thread::sleep(Duration::from_millis(150));
    for child in &mut children.0 {
        assert!(
            child.try_wait().unwrap().is_none(),
            "writer bypassed shared lock"
        );
    }
    assert_eq!(fs::read(&exclude).unwrap(), original);
    let mut expected_prefix = original.to_vec();
    expected_prefix.extend_from_slice(b"\n# added while holding the transaction lock\n");
    fs::write(&exclude, &expected_prefix).unwrap();
    drop(lock);
    for child in &mut children.0 {
        until(|| child.try_wait().unwrap().is_some());
        assert!(child.wait().unwrap().success());
    }
    let bytes = fs::read(&exclude).unwrap();
    assert!(bytes.starts_with(&expected_prefix));
    let mut additions: Vec<_> = bytes[expected_prefix.len()..]
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .collect();
    additions.sort();
    assert_eq!(additions, [b"/duplicate/".as_slice(), b"/one/", b"/two/"]);
}
