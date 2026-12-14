use super::*;

fn git(repo: &Path, args: &[&str]) -> String {
    let out = StdCommand::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn commit(repo: &Path, message: &str) {
    git(
        repo,
        &[
            "-c",
            "user.email=t@e.st",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
    );
}

#[test]
fn install_never_promotes_a_checkout_base_to_user_settings() {
    let e = Env::new();
    let repo = e.repo();
    git(&repo, &["branch", "-m", "develop"]);
    git(&repo, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
    git(
        &repo,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/trunk",
        ],
    );
    std::fs::remove_dir_all(e.trk_dir()).unwrap();
    e.ok(&["install"]);
    let path = e.trk_dir().join("config.toml");
    let settings = std::fs::read_to_string(&path).unwrap();
    let config: toml::Table = toml::from_str(&settings).unwrap();
    assert!(config["run"].get("base").is_none());

    git(
        &repo,
        &["symbolic-ref", "--delete", "refs/remotes/origin/HEAD"],
    );
    // A different invocation branch must not change the installation.
    let linked = e.dir.path().join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "other",
            linked.to_str().unwrap(),
        ],
    );
    let out = e
        .cmd()
        .current_dir(&linked)
        .args(["--json", "install"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), settings);

    git(&repo, &["checkout", "-q", "--detach"]);
    e.ok(&["install"]);
    assert_eq!(std::fs::read_to_string(path).unwrap(), settings);
}

#[test]
fn run_starts_at_base_and_local_gate_lands_on_that_base() {
    // Both an explicit setting and primary branch detection must ignore the
    // unrelated branch currently checked out in the primary checkout.
    for explicit in [true, false] {
        let e = Env::new();
        let repo = e.repo();
        git(&repo, &["branch", "-m", "trunk"]);
        git(&repo, &["branch", "develop"]);
        git(&repo, &["update-ref", "refs/remotes/origin/trunk", "HEAD"]);
        git(
            &repo,
            &[
                "symbolic-ref",
                "refs/remotes/origin/HEAD",
                "refs/remotes/origin/trunk",
            ],
        );
        let base = if explicit { "develop" } else { "trunk" };
        e.set_config(
            "base = \"main\"",
            if explicit { "base = \"develop\"" } else { "" },
        );
        let base_commit = git(&repo, &["rev-parse", base]);
        git(&repo, &["checkout", "-q", "-b", "unrelated"]);
        commit(&repo, "unrelated work");
        assert_ne!(git(&repo, &["rev-parse", "HEAD"]), base_commit);

        let id = e.create(&["Land on the configured base"]);
        let spec = e.ok(&["run", &id, "--print", "--full"]);
        let wt = PathBuf::from(spec["workspace"]["worktree"].as_str().unwrap());
        assert_eq!(git(&wt, &["rev-parse", "HEAD"]), base_commit);
        commit(&wt, "issue change");
        let issue_commit = git(&wt, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-q", base]);

        let out = e
            .cmd()
            .current_dir(&wt)
            .env("TRK_ACTOR", spec["identity"]["actor"].as_str().unwrap())
            .args([
                "--json",
                "wait",
                &id,
                "--gate",
                "local-merged",
                "--reason",
                "land on configured base",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        let result = e.ok(&["queue", "run", &id]);
        assert_eq!(result["results"][0]["result"], "passed", "{result:#}");
        assert_eq!(git(&repo, &["rev-parse", "HEAD"]), issue_commit);
        assert_eq!(e.ok(&["show", &id])["state"], "closed");
    }
}
