use super::*;
use std::os::unix::fs::symlink;

#[test]
fn prepared_and_published_checkouts_exclude_overlapping_claims() {
    let f = Fixture::new("github");
    let other = f.create();
    let prepared = interrupt_publication(&f, &mut f.command(&f.adopt()));
    let path = Path::new(prepared["worktree"].as_str().unwrap());
    let alias = f.dir.path().join("alias");
    symlink(path, &alias).unwrap();
    fs::create_dir(path.join("src")).unwrap();
    let check_reserved = || {
        for requested in [
            path.to_owned(),
            path.parent().unwrap().to_owned(),
            path.join("src"),
            alias.join("src/../missing/child"),
            PathBuf::from("alias/relative"),
        ] {
            let error = f.refuse(&["claim", &other, "--worktree", requested.to_str().unwrap()]);
            assert_eq!(error["code"], "busy", "{requested:?}: {error}");
            assert_eq!(error["owner"], f.id);
            assert_eq!(error["worktree"], json!(path));
        }
        assert_eq!(f.ok(&["show", &other])["state"], "open");
    };
    check_reserved();
    let binding = f.ok(&f.adopt());
    assert_eq!(binding["binding"]["worktree"], json!(path));
    check_reserved();
    f.git(&["branch", "next"]);
    f.ok(&f.branch("next"));
    check_reserved();
    // Similar names without a component boundary do not overlap.
    let sibling = format!("{}-sibling", path.display());
    f.ok(&["claim", &other, "--worktree", &sibling]);
}

#[test]
fn existing_claims_fence_adoption_preview_and_reservation_in_both_directions() {
    let f = Fixture::new("local");
    let other = f.create();
    let args = f.branch(BRANCH);
    let preview = response(f.command(&args).arg("--dry-run"), true);
    let target = Path::new(preview["binding"]["worktree"].as_str().unwrap());
    let parent = target.parent().unwrap();
    fs::create_dir_all(parent).unwrap();
    symlink(parent, f.dir.path().join("alias")).unwrap();
    let descendant = Path::new("alias")
        .join(target.file_name().unwrap())
        .join("src");
    for path in [parent, target, descendant.as_path()] {
        f.ok(&["claim", &other, "--worktree", path.to_str().unwrap()]);
        for error in [
            response(f.command(&args).arg("--dry-run"), false),
            f.refuse(&args),
        ] {
            assert_eq!(error["code"], "stale_issue", "{error}");
            assert_eq!(error["owner"], other);
        }
        assert!(!target.exists());
        assert!(f.show().get("work_binding").is_none());
        f.ok(&["release", &other]);
    }
    let sibling = format!("{}-another", target.display());
    f.ok(&["claim", &other, "--worktree", &sibling]);
    assert_eq!(f.ok(&args)["binding"]["worktree"], json!(target));
}

#[test]
fn publication_rechecks_a_claim_path_that_became_an_alias_during_preparation() {
    let f = Fixture::new("github");
    let other = f.create();
    let alias = f.dir.path().join("pending");
    f.ok(&[
        "claim",
        &other,
        "--worktree",
        alias.join("src").to_str().unwrap(),
    ]);
    // Simulate a path change after Git created the checkout but before the
    // final provider read returns. No tracker state is edited by the fixture.
    let provider = f.dir.path().join("bin/gh");
    let original = f.dir.path().join("bin/original");
    fs::rename(&provider, &original).unwrap();
    script(
        &provider,
        r#"#!/bin/sh
set -eu
if [ -f "$HOME/reads" ]; then
    ln -s "$HOME"/tracker/worktrees/*/*.adopt-* "$HOME/pending"
fi
exec "$HOME/bin/original" "$@"
"#,
    );
    let error = f.refuse(&f.adopt());
    assert_eq!(error["cause"]["owner"], other, "{error}");
    assert!(f.show().get("work_binding").is_none());
    let prepared = &error["preparation"]["worktree"];
    assert_eq!(json!(fs::read_link(&alias).unwrap()), *prepared);
    fs::rename(original, provider).unwrap();
    f.ok(&["release", &other]);
    let resumed = f.ok(&f.adopt());
    assert_eq!(resumed["recovery"], true);
    assert_eq!(resumed["binding"]["worktree"], *prepared);
}

#[test]
fn returning_to_a_branch_cannot_drop_or_replace_its_target() {
    let f = Fixture::new("github");
    let first = f.ok(&f.adopt());
    f.git(&["branch", "intervening"]);
    let second = f.ok(&f.branch("intervening"));
    let mut changed = f.pr.clone();
    changed["id"] = json!("other-target");
    f.snapshot(&changed);
    for args in [&f.branch(BRANCH)[..], &f.adopt()[..]] {
        let preview = response(f.command(args).arg("--dry-run"), false);
        assert_eq!(preview["reason"], "TARGET_IDENTITY_MISMATCH");
        assert_eq!(f.refuse(args)["reason"], "TARGET_IDENTITY_MISMATCH");
    }
    assert_eq!(f.show()["work_binding"], second["binding"]);
    f.snapshot(&f.pr);
    let third = f.ok(&f.adopt());
    assert_eq!(third["binding"]["worktree"], first["binding"]["worktree"]);
    assert_eq!(third["binding"]["target"], first["binding"]["target"]);
}

#[test]
fn reuse_rechecks_the_destination_even_when_unchanged() {
    let f = Fixture::new("github");
    let first = f.ok(&f.adopt());
    let path = first["binding"]["worktree"].as_str().unwrap();
    f.git(&["config", "extensions.worktreeConfig", "true"]);
    f.git(&[
        "-C",
        path,
        "config",
        "--worktree",
        "remote.origin.pushurl",
        "https://github.com/another/repo.git",
    ]);
    response(f.command(&f.adopt()).arg("--dry-run"), false);
    f.refuse(&f.adopt());
    assert_eq!(f.show()["work_binding"], first["binding"]);
    f.git(&["branch", "intervening"]);
    f.ok(&f.branch("intervening"));
    response(f.command(&f.adopt()).arg("--dry-run"), false);
}

#[test]
fn damaged_outgoing_workspace_is_reported_but_never_reused() {
    let f = Fixture::new("local");
    let args = f.branch(BRANCH);
    let preview = response(f.command(&args).arg("--dry-run"), true);
    let default = Path::new(preview["current_workspace"]["path"].as_str().unwrap());
    fs::create_dir_all(default).unwrap();
    fs::write(default.join("keep"), "local").unwrap();
    let first = f.ok(&args);
    assert!(first["current_workspace"]["error"]["message"].is_string());
    let path = first["binding"]["worktree"].as_str().unwrap();
    f.git(&["-C", path, "checkout", "--detach"]);
    f.git(&["branch", "other"]);
    let other = f.branch("other");
    let preview = response(f.command(&other).arg("--dry-run"), true);
    assert!(preview["current_workspace"]["error"]["message"].is_string());
    let second = f.ok(&other);
    assert_eq!(second["current_workspace"]["path"], path);
    assert!(second["current_workspace"]["error"]["message"].is_string());
    f.refuse(&args);
    assert_eq!(f.show()["work_binding"], second["binding"]);
    assert_eq!(f.git(&["-C", path, "branch", "--show-current"]), "");
    assert_eq!(fs::read_to_string(default.join("keep")).unwrap(), "local");
}

// Allow resolution on the primary but interrupt publication after Git has
// prepared the checkout. Restore the normal provider for the next command.
fn interrupt_publication(f: &Fixture, command: &mut Command) -> Value {
    let provider = f.dir.path().join("bin/gh");
    let original = f.dir.path().join("bin/original");
    fs::rename(&provider, &original).unwrap();
    script(
        &provider,
        r#"#!/bin/sh
mkdir "$HOME/first-resolution" || exit 1
exec "$HOME/bin/original" "$@"
"#,
    );
    let error = response(command, false);
    fs::rename(original, provider).unwrap();
    assert_eq!(error["preparation"]["branch"], BRANCH, "{error}");
    error["preparation"].clone()
}

#[test]
fn reprepare_requires_removal_and_recovers_at_a_fresh_path() {
    let f = Fixture::new("github");
    let first = f.ok(&f.adopt());
    let old = Path::new(first["binding"]["worktree"].as_str().unwrap());
    let mut args = f.adopt().to_vec();
    args.push("--reprepare");
    f.refuse(&args);
    f.git(&["-C", old.to_str().unwrap(), "checkout", "--detach"]);
    fs::remove_dir_all(old).unwrap();
    // A stale registration matters even when it no longer names this branch.
    f.refuse(&args);
    f.git(&["worktree", "prune", "--expire", "now"]);
    assert_eq!(f.refuse(&f.adopt())["reason"], "WORKTREE_CHANGED");
    let preview = response(f.command(&args).arg("--dry-run"), true);
    let new = Path::new(preview["binding"]["worktree"].as_str().unwrap());
    assert_ne!(new, old);
    assert!(!new.exists());
    fs::create_dir(new).unwrap();
    f.refuse(&args);
    fs::remove_dir(new).unwrap();
    let preparation = interrupt_publication(&f, &mut f.command(&args));
    assert_eq!(preparation["worktree"], json!(new));
    assert_eq!(f.show()["work_binding"], first["binding"]);
    f.refuse(&f.adopt());
    let resumed = f.ok(&args);
    assert_eq!(resumed["recovery"], true);
    assert_eq!(resumed["binding"]["worktree"], json!(new));
    assert_eq!(resumed["binding"]["previous_revision"], 1);
    assert_eq!(resumed["binding"]["target"], first["binding"]["target"]);
    assert!(!old.exists());
    assert_eq!(f.ok(&f.adopt())["action"], "unchanged");
    let events = f.ok(&["show", &f.id, "--with", "events"]);
    assert!(
        events["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| { event["payload"]["changes"]["work_binding"]["to"] == first["binding"] })
    );
}

#[test]
fn only_an_idle_human_can_abandon_an_interrupted_preparation() {
    let f = Fixture::new("github");
    f.git(&["branch", "earlier"]);
    let first = f.ok(&f.branch("earlier"));
    let preparation = interrupt_publication(&f, &mut f.command(&f.adopt()));
    let path = Path::new(preparation["worktree"].as_str().unwrap());
    fs::write(path.join("base"), "preserve").unwrap();
    fs::write(f.dir.path().join("fail"), "offline").unwrap();
    let args = ["adopt", &f.id, "--abandon-preparation", BRANCH];
    let preview = response(f.command(&args).arg("--dry-run"), true);
    assert_eq!(preview["preparation"]["worktree"], json!(path));
    assert_eq!(preview["current_binding"], first["binding"]);
    let agent = response(
        f.command(&args).env("TRK_ACTOR", "agent:omp:fixture"),
        false,
    );
    assert_eq!(agent["code"], "not_permitted");
    f.ok(&["claim", &f.id]);
    f.refuse(&args);
    f.ok(&["release", &f.id]);
    f.refuse(&["adopt", &f.id, "--abandon-preparation", "earlier"]);
    let abandoned = f.ok(&args);
    assert_eq!(abandoned["preparation"], preview["preparation"]);
    assert_eq!(f.show()["work_binding"], first["binding"]);
    assert_eq!(fs::read_to_string(path.join("base")).unwrap(), "preserve");
    assert_eq!(f.refuse(&args)["code"], "not_found");
    let events = f.ok(&["show", &f.id, "--with", "events"]);
    assert!(events["events"].as_array().unwrap().iter().any(|event| {
        event["actor"] == HUMAN
            && event["payload"]["changes"]["adoption_preparation"]["from"] == preview["preparation"]
    }));
}

#[test]
fn refused_upgrade_never_creates_wal_sidecars_on_apply() {
    let f = Fixture::new("local");
    let home = f.dir.path().join("other-home");
    response(
        f.command(&["install", "--minimal"]).env("TRK_HOME", &home),
        true,
    );
    let db = home.join("trk.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=999;")
        .unwrap();
    drop(conn);
    let before = fs::read(&db).unwrap();
    let error = response(f.command(&f.branch(BRANCH)).env("TRK_HOME", &home), false);
    assert_eq!(error["code"], "newer_database");
    assert_eq!(fs::read(&db).unwrap(), before);
    assert!(!home.join("trk.db-shm").exists());
    assert!(!home.join("trk.db-wal").exists());
}
