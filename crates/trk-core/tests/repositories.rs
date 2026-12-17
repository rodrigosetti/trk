use std::sync::Barrier;

use serde_json::json;
use trk_core::content::FieldList;
use trk_core::ops::{ClaimOpts, Edit, NewIssue};
use trk_core::provenance::ImportMapping;
use trk_core::repository::Checkout;
use trk_core::run::RunOpts;
use trk_core::view::With;
use trk_core::{Code, Ctx, State, Store, StoreOpts};

const HUMAN: &str = "human:owner@example.com";
const AGENT: &str = "agent:omp:checkout";

fn checkout(clone: &str) -> Checkout {
    Checkout {
        primary_root: format!("/work/{clone}/api"),
        git_common_dir: format!("/work/{clone}/api/.git"),
        git_identity: format!("device:inode:{clone}"),
    }
}

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn setup() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    (dir, store)
}

fn filing(repository: Option<Checkout>) -> NewIssue {
    NewIssue {
        title: "Inspect API".into(),
        repository,
        ..Default::default()
    }
}

fn switch(repository: Option<Checkout>) -> Edit {
    Edit {
        repository: Some(repository),
        ..Default::default()
    }
}

#[test]
fn followups_check_their_own_policy_and_never_inherit_the_source_checkout() {
    use trk_core::config_v2::RepositoryPolicy::{Forbidden, Optional, Required};

    let (_dir, mut store) = setup();
    let contract = |repository| FieldList {
        repository,
        fields: vec![],
        origin: json!({"catalog": "fixture"}),
    };
    store.opts.type_fields = Some(
        [
            ("code".into(), contract(Required)),
            ("study".into(), contract(Optional)),
            ("personal".into(), contract(Forbidden)),
        ]
        .into(),
    );
    store.opts.default_type = "study".into();
    let parent = store
        .write(HUMAN, false, |c| c.create(filing(Some(checkout("one")))))
        .unwrap();
    let child = |name: &str, repository| NewIssue {
        issue_type: Some(name.into()),
        followup_of: Some(parent.clone()),
        blocked_by: vec![parent.clone()],
        ..filing(repository)
    };
    for new in [
        child("code", None),
        child("personal", Some(checkout("two"))),
    ] {
        let error = store.write(AGENT, false, |c| c.create(new)).unwrap_err();
        assert_eq!(error.code(), Code::InvalidField);
        assert!(error.message().contains("--repo"));
    }
    store
        .write(AGENT, false, |c| {
            assert_eq!(c.repositories()?.len(), 1);
            assert_eq!(c.list("", None, None)?.len(), 1);
            let id = c.create(child("study", None))?;
            assert_eq!(c.issue(&id)?.repository_id, None);
            assert_eq!(c.events(&id)?[0].payload["followup_of"], parent);
            assert_eq!(c.blocked_by(&id)?, std::slice::from_ref(&parent));
            let code = c.create(child("code", Some(checkout("two"))))?;
            assert_eq!(
                c.issue(&code)?.repository_id,
                c.repository_id(&checkout("two"))?
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn a_check_still_using_a_reopened_issue_blocks_reassignment() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |c| {
            let id = c.create(filing(Some(checkout("one"))))?;
            c.check_lock_take(41, None)?;
            c.check_lock_current(41, None, Some(&id), 60)?;
            Ok(id)
        })
        .unwrap();
    let error = store
        .write(HUMAN, false, |c| c.edit(&id, switch(None)))
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    store
        .write(HUMAN, false, |c| {
            assert!(c.issue(&id)?.repository_id.is_some());
            c.check_lock_release(41)?;
            c.edit(&id, switch(None))?;
            assert!(c.issue(&id)?.repository_id.is_none());
            Ok(())
        })
        .unwrap();
}

#[test]
fn explicit_associations_have_immutable_attributed_history_without_a_checkout() {
    const ID: &str = "00a7z";

    let (dir, mut store) = setup();
    let mut fields = FieldList {
        repository: trk_core::config_v2::RepositoryPolicy::Optional,
        fields: vec!["question".into()],
        origin: json!({"catalog":"filing"}),
    };
    let issue_type = store.opts.default_type.clone();
    store.opts.type_fields = Some([(issue_type.clone(), fields.clone())].into());
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                id: Some(ID.into()),
                answers: Some(vec![("question".into(), "literal #app-001".into())]),
                ..filing(None)
            })
        })
        .unwrap();
    assert_eq!(id, ID);
    let original = store.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(original.repository_id, None);
    assert_eq!(
        store.read(None, |c: &Ctx<'_>| c.repositories()).unwrap(),
        [] as [trk_core::repository::Repository; 0]
    );
    fields.origin = json!({"catalog":"destination"});
    store.opts.type_fields = Some([(issue_type.clone(), fields.clone())].into());
    let changes = store
        .write(HUMAN, false, |c| c.edit(&id, switch(Some(checkout("one")))))
        .unwrap();
    let repo = store
        .read(None, |c| c.repository_id(&checkout("one")))
        .unwrap()
        .unwrap();
    assert_eq!(
        changes["repository_id"],
        json!({"from":null, "to":repo, "origin":fields.origin})
    );
    store.opts.type_fields = Some(std::collections::BTreeMap::new());
    store
        .write(HUMAN, false, |c| {
            c.edit(
                &id,
                Edit {
                    title: Some("Renamed".into()),
                    ..Default::default()
                },
            )
        })
        .unwrap();
    let linked = store.read(None, |c| c.issue(&id)).unwrap();
    assert_eq!(linked.content, original.content);
    assert_eq!(linked.repository_id.as_ref(), Some(&repo));
    let shown = store.read(None, |c| c.show(&id, With::default())).unwrap();
    assert_eq!(shown["id"], ID);
    assert_eq!(shown["repository"]["id"], repo);
    assert_eq!(
        store.read(None, |c| c.list("", None, None)).unwrap()[0]
            .repository
            .as_ref()
            .unwrap()
            .checkout,
        checkout("one")
    );
    fields.fields.push("extra".into());
    store.opts.type_fields = Some([(issue_type.clone(), fields.clone())].into());
    let error = store
        .write(HUMAN, false, |c| c.edit(&id, switch(Some(checkout("two")))))
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidField);
    assert_eq!(store.read(None, |c| c.issue(&id)).unwrap(), linked);
    assert_eq!(
        store
            .read(None, |c| c.repository_id(&checkout("two")))
            .unwrap(),
        None
    );
    fields.fields.pop();
    store.opts.type_fields = Some([(issue_type, fields)].into());
    store
        .write(HUMAN, false, |c| c.edit(&id, switch(None)))
        .unwrap();
    for sql in [
        "DELETE FROM repository",
        "UPDATE issue SET repository_id = 'missing'",
        "UPDATE event SET payload = '{}'",
        "DELETE FROM event",
        "INSERT OR REPLACE INTO event SELECT seq, issue_id, actor, at, op, '{}' FROM event",
    ] {
        assert!(store.conn().execute(sql, []).is_err(), "{sql}");
    }
    drop(store);
    let store = Store::open_read_only(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    store
        .read(None, |c| {
            let reopened = c.issue(ID)?;
            assert_eq!(reopened.id, ID);
            assert_eq!(reopened.title, "Renamed");
            assert_eq!(reopened.repository_id, None);
            assert_eq!(reopened.content, original.content);
            let events = c.events(&id)?;
            assert_eq!(events.len(), 4);
            assert_eq!(events[1].payload["changes"], json!(changes));
            assert_eq!(events[3].actor, HUMAN);
            assert_eq!(events[3].payload["changes"]["repository_id"]["from"], repo);
            assert!(events[3].payload["changes"]["repository_id"]["to"].is_null());
            assert_eq!(c.repository(&repo)?.checkout, checkout("one"));
            Ok(())
        })
        .unwrap();
}

#[test]
fn competing_first_uses_converge_without_collapsing_names_or_rebinding_paths() {
    let (dir, store) = setup();
    let path = dir.path().join("trk.db");
    let barrier = Barrier::new(2);
    let create = |mut connection: Store| {
        barrier.wait();
        connection
            .write(HUMAN, false, |c| c.create(filing(Some(checkout("one")))))
            .unwrap()
    };
    let other = Store::open(&path, StoreOpts::default()).unwrap();
    let (a, b) = std::thread::scope(|scope| {
        let first = scope.spawn(|| create(store));
        let second = create(other);
        (first.join().unwrap(), second)
    });
    let mut store = Store::open(&path, StoreOpts::default()).unwrap();
    let one = store
        .read(None, |c| {
            assert_ne!(a, b);
            assert_eq!(c.repositories()?.len(), 1);
            let one = c.issue(&a)?.repository_id.unwrap();
            assert_eq!(c.issue(&b)?.repository_id.as_ref(), Some(&one));
            assert_eq!(c.events(&b)?[0].payload["repository_id"], one);
            Ok(one)
        })
        .unwrap();
    for conflict in [
        Checkout {
            git_identity: "replaced".into(),
            ..checkout("one")
        },
        Checkout {
            git_common_dir: checkout("one").git_common_dir,
            ..checkout("two")
        },
        Checkout {
            git_identity: checkout("one").git_identity,
            ..checkout("two")
        },
    ] {
        let error = store
            .write(HUMAN, false, |c| c.create(filing(Some(conflict))))
            .unwrap_err();
        assert_eq!(error.code(), Code::InvalidState);
    }
    let clone = store
        .write(HUMAN, false, |c| c.create(filing(Some(checkout("two")))))
        .unwrap();
    store
        .read(None, |c| {
            assert_ne!(c.issue(&clone)?.repository_id.unwrap(), one);
            assert_eq!(c.repositories()?.len(), 2);
            assert_eq!(c.list("", None, None)?.len(), 3);
            Ok(())
        })
        .unwrap();
}

#[test]
fn previews_and_late_failures_leave_no_registration_or_partial_graph() {
    let (_dir, mut store) = setup();
    let issue = store
        .write(HUMAN, false, |c| c.create(filing(None)))
        .unwrap();
    let before = store.read(None, |c| c.events(&issue)).unwrap();
    assert_eq!(
        store
            .read(None, |c| c.repository_id(&checkout("one")))
            .unwrap(),
        None
    );
    store
        .write(HUMAN, true, |c| c.create(filing(Some(checkout("one")))))
        .unwrap();
    let error = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                blocked_by: vec![issue.clone()],
                blocks: vec![issue.clone()],
                ..filing(Some(checkout("one")))
            })
        })
        .unwrap_err();
    assert_eq!(error.code(), Code::Cycle);
    assert!(
        store
            .write(HUMAN, false, |c| c.edit(
                &issue,
                Edit {
                    title: Some("  ".into()),
                    ..switch(Some(checkout("one")))
                }
            ))
            .is_err()
    );
    store
        .read(None, |c| {
            assert_eq!(
                c.repositories()?,
                [] as [trk_core::repository::Repository; 0]
            );
            assert_eq!(c.events(&issue)?, before);
            assert_eq!(c.list("", None, None)?.len(), 1);
            assert_eq!(c.blocked_by(&issue)?, [] as [std::string::String; 0]);
            Ok(())
        })
        .unwrap();
    let linked = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                blocked_by: vec![issue.clone()],
                ..filing(Some(checkout("one")))
            })
        })
        .unwrap();
    assert_eq!(
        store.read(None, |c| c.blocked_by(&linked)).unwrap(),
        std::slice::from_ref(&issue)
    );
    assert_eq!(
        store
            .write(AGENT, false, |c| c.claim(&linked, ClaimOpts::default()))
            .unwrap_err()
            .code(),
        Code::Blocked
    );
    store
        .write(HUMAN, false, |c| c.close(&issue, "done", None, false))
        .unwrap();
    assert_eq!(
        store.read(None, |c| c.blocked_by(&linked)).unwrap(),
        [] as [std::string::String; 0]
    );
}

#[test]
fn runs_pin_their_original_association_across_release_reassignment_and_relocation() {
    const ID: &str = "00b7z";

    let (dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |c| {
            c.create(NewIssue {
                id: Some(ID.into()),
                ..filing(Some(checkout("one")))
            })
        })
        .unwrap();
    let launch = |store: &mut Store, actor: &str, path: &str| {
        store
            .write(actor, false, |c| {
                let claim = c.claim(
                    &id,
                    ClaimOpts {
                        worktree: Some(path.into()),
                        launcher: Some("test".into()),
                        ..Default::default()
                    },
                )?;
                c.prepare_run(claim.id, RunOpts::default())
            })
            .unwrap()
    };
    let run = launch(&mut store, AGENT, &checkout("one").primary_root);
    assert_eq!(run.checkout, Some(checkout("one")));
    assert_eq!(
        run.repository_id,
        store.read(None, |c| c.issue(&id)).unwrap().repository_id
    );
    let error = store
        .write(HUMAN, false, |c| c.edit(&id, switch(None)))
        .unwrap_err();
    assert_eq!(error.code(), Code::InvalidState);
    store
        .read(None, |c| {
            assert_eq!(c.issue(&id)?.state, State::Claimed);
            assert_eq!(c.active_claim(&id)?.unwrap().run_id.as_ref(), Some(&run.id));
            Ok(())
        })
        .unwrap();
    store
        .write(AGENT, false, |c| c.release_claim(&id, false, None))
        .unwrap();
    store
        .write(HUMAN, false, |c| c.edit(&id, switch(None)))
        .unwrap();
    let replacement = "agent:omp:replacement";
    let scratch = launch(&mut store, replacement, "/scratch");
    assert_eq!((scratch.repository_id, scratch.checkout), (None, None));
    store
        .write(replacement, false, |c| c.release_claim(&id, false, None))
        .unwrap();
    store
        .write(HUMAN, false, |c| c.edit(&id, switch(Some(checkout("two")))))
        .unwrap();
    let mut moved = checkout("one");
    moved.primary_root = "/moved".into();
    moved.git_common_dir = "/moved/.git".into();
    let repository = store
        .write(HUMAN, false, |c| {
            c.move_repository(&checkout("one").primary_root, &moved)
        })
        .unwrap();
    assert_eq!(Some(repository.id), run.repository_id);
    assert_eq!(repository.checkout, moved);
    assert!(
        store
            .conn()
            .execute(
                "UPDATE run SET primary_root = '/moved' WHERE id = ?1",
                [&run.id]
            )
            .is_err()
    );
    drop(store);
    let store = Store::open(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    store
        .read(None, |c| {
            assert_eq!(c.issue(&id)?.state, State::Open);
            assert!(c.active_claim(&id)?.is_none());
            let history = c.run_history(&id)?;
            assert_eq!(history[0].issue_id.as_str(), ID);
            assert_eq!(history[1].issue_id.as_str(), ID);
            assert_eq!(history[0].repository_id, run.repository_id);
            assert_eq!(history[0].checkout, run.checkout);
            assert_eq!(history[0].worktree, run.worktree);
            assert_eq!(history[0].launcher, run.launcher);
            assert_eq!(history[1].repository_id, None);
            let reassigned = c.issue(ID)?;
            assert_eq!(reassigned.id, ID);
            assert_ne!(reassigned.repository_id, run.repository_id);
            Ok(())
        })
        .unwrap();
}

#[test]
fn retained_branch_blocks_detach_until_successful_collection() {
    let (_dir, mut store) = setup();
    let id = store
        .write(HUMAN, false, |c| c.create(filing(Some(checkout("one")))))
        .unwrap();
    let branch = format!("trk/{id}");
    store
        .write(AGENT, false, |c| {
            let claim = c.claim(
                &id,
                ClaimOpts {
                    worktree: Some("/worktrees/one".into()),
                    ..Default::default()
                },
            )?;
            c.prepare_run(
                claim.id,
                RunOpts {
                    branch: Some(branch.clone()),
                    ..Default::default()
                },
            )?;
            c.release_claim(&id, false, None)
        })
        .unwrap();
    assert_eq!(
        store
            .write(HUMAN, false, |c| c.edit(&id, switch(None)))
            .unwrap_err()
            .code(),
        Code::InvalidState
    );
    store
        .write(HUMAN, false, |c| {
            c.close(&id, "done", None, false)?;
            c.check_lock_take(41, None)?;
            assert!(c.gc_reserve(&id, c.issue_revision(&id)?, 41)?);
            assert!(c.gc_finish(&id, 41, true)?);
            c.reopen(&id, None)?;
            c.edit(&id, switch(None))?;
            assert!(c.issue(&id)?.repository_id.is_none());
            assert_eq!(c.run_history(&id)?[0].branch.as_ref(), Some(&branch));
            Ok(())
        })
        .unwrap();
}

#[test]
fn import_ledger_namespaces_keys_and_preserves_binary_evidence_atomically() {
    let (dir, mut store) = setup();
    let mapping = |destination: &str| ImportMapping {
        entity_kind: "event".into(),
        old_key: "001".into(),
        destination_key: destination.into(),
        original: Some(vec![0xff, 0, b'{', b'}']),
    };
    store
        .write(HUMAN, false, |c| {
            c.create(filing(None))?;
            c.create(filing(None))
        })
        .unwrap();
    assert!(
        store
            .write(HUMAN, false, |c| c.record_import(
                "api",
                "hash-a",
                &[mapping("1"), mapping("2")]
            ))
            .is_err()
    );
    assert_eq!(
        store.read(None, |c| c.import_fingerprint("api")).unwrap(),
        None
    );
    for (source, hash, key) in [("api", "hash-a", "1"), ("web", "hash-b", "2")] {
        store
            .write(HUMAN, false, |c| {
                c.record_import(source, hash, &[mapping(key)])
            })
            .unwrap();
    }
    assert!(
        store
            .write(HUMAN, false, |c| c.record_import(
                "api",
                "changed",
                &[mapping("43")]
            ))
            .is_err()
    );
    assert!(
        store
            .write(HUMAN, false, |c| c.record_import(
                "copy",
                "hash-a",
                &[mapping("44")]
            ))
            .is_err()
    );
    for sql in [
        "DELETE FROM import_source",
        "UPDATE import_source SET fingerprint = 'new'",
        "DELETE FROM import_mapping",
        "UPDATE import_mapping SET original = NULL",
    ] {
        assert!(store.conn().execute(sql, []).is_err());
    }
    drop(store);
    let store = Store::open_read_only(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    store
        .read(None, |c| {
            assert_eq!(c.import_mapping("api", "event", "001")?, Some(mapping("1")));
            assert_eq!(c.import_mapping("web", "event", "001")?, Some(mapping("2")));
            assert_eq!(c.import_mapping("api", "claim", "001")?, None);
            assert_eq!(c.import_fingerprint("api")?.as_deref(), Some("hash-a"));
            Ok(())
        })
        .unwrap();
}

#[test]
fn historical_mentions_use_the_origin_ledger_and_never_guess_a_source() {
    let (_dir, mut store) = setup();
    let mapping = |old: &str, new: &str| ImportMapping {
        entity_kind: "issue".into(),
        old_key: old.into(),
        destination_key: new.into(),
        original: None,
    };
    store
        .write(HUMAN, false, |c| {
            for id in ["00001", "00002", "00003", "00004"] {
                c.create(NewIssue {
                    id: Some(id.into()),
                    ..filing(None)
                })?;
            }
            c.record_import(
                "left",
                "hash-a",
                &[
                    mapping("old-app-1", "00001"),
                    mapping("001", "00003"),
                    ImportMapping::source_path("../api", "right"),
                    ImportMapping::source_path("/old/repos/api", "right"),
                ],
            )?;
            c.record_import(
                "right",
                "hash-b",
                &[
                    mapping("old-app-1", "00002"),
                    ImportMapping::source_path("../api", "left"),
                ],
            )
        })
        .unwrap();
    store
        .read(None, |c| {
            let body = "先 (../api:old-app-1), .:old-app-1 ./:001 /old/repos/api:old-app-1 #00004";
            let found = c.issue_references("00001", body)?;
            let ids = found.iter().map(|r| r.id.as_str()).collect::<Vec<_>>();
            assert_eq!(ids, ["00002", "00001", "00003", "00002", "00004"]);
            for reference in &found {
                assert!(reference.resolved && reference.error.is_none());
                assert_eq!(reference.text, &body[reference.start..reference.end]);
            }
            assert_eq!(found[0].text, "../api:old-app-1");
            assert_eq!(found[4].text, "#00004");
            let local = c.issue_mentions(body)?;
            assert_eq!(local.len(), 1);
            assert_eq!(local[0].id, "00004");
            let reverse = c.issue_references("00002", "../api:old-app-1")?;
            assert_eq!(reverse[0].id, "00001");

            // `left` is a token, not a path. Neither a unique old ID nor a
            // matching live ID is evidence about the intended destination.
            let missing =
                c.issue_references("00001", "left:001 api:old-app-1 ../api:001 ../api:00004")?;
            assert_eq!(missing.len(), 4);
            for reference in &missing {
                assert!(!reference.resolved);
                assert!(reference.error.is_some());
            }
            assert_eq!(missing[0].id, "001");
            assert_eq!(missing[1].id, "old-app-1");
            assert!(missing[1].error.as_ref().unwrap().contains("ambiguous"));
            assert!(missing[2].error.as_ref().unwrap().contains("001"));
            let native = c.issue_references("00004", "../api:old-app-1 .:001")?;
            assert_eq!(native.len(), 2);
            assert!(native.iter().all(|r| !r.resolved));
            let urls = "https://example.test:8443/../api:old-app-1 https://host/#00004 \
                        [story](../api:old-app-1) user@example.test:001 09:10";
            assert_eq!(
                c.issue_references("00001", urls)?,
                [] as [trk_core::mentions::IssueReference; 0]
            );
            Ok(())
        })
        .unwrap();
}

#[test]
fn imported_edges_require_exact_source_mappings_and_share_the_live_dag() {
    let (_dir, mut store) = setup();
    let mapping = |id: &str| ImportMapping {
        entity_kind: "issue".into(),
        old_key: "old-1".into(),
        destination_key: id.into(),
        original: None,
    };
    let api = store
        .write(HUMAN, false, |c| {
            let id = c.create(NewIssue {
                id: Some("00012".into()),
                ..filing(Some(checkout("api")))
            })?;
            c.record_import("api", "hash-a", &[mapping(&id)])?;
            Ok(id)
        })
        .unwrap();
    // Neither another source with the same key nor a live issue with the
    // missing key may satisfy the reference. Roll back the entire candidate.
    for endpoint in [("unknown", "old-1"), ("api", api.as_str())] {
        let err = store
            .write(HUMAN, false, |c| {
                let web = c.create(filing(Some(checkout("web"))))?;
                c.record_import("web", "hash-b", &[mapping(&web)])?;
                c.import_dependency(endpoint, ("web", "old-1"))
            })
            .unwrap_err();
        assert_eq!(err.code(), Code::InvalidState);
        assert!(err.message().contains(endpoint.1));
        store
            .read(None, |c| {
                assert_eq!(c.import_fingerprint("web")?, None);
                assert_eq!(c.repository_id(&checkout("web"))?, None);
                assert_eq!(c.list("ready", None, None)?.len(), 1);
                Ok(())
            })
            .unwrap();
    }
    let web = store
        .write(HUMAN, false, |c| {
            let web = c.create(filing(Some(checkout("web"))))?;
            c.record_import("web", "hash-b", &[mapping(&web)])?;
            assert!(c.import_dependency(("api", "old-1"), ("web", "old-1"))?);
            assert_eq!(c.blocked_by(&web)?, std::slice::from_ref(&api));
            assert!(c.query_matches(&api, "id=00012 ready")?);
            assert!(c.query_matches(&web, "blocked blocked-by=00012")?);
            Ok(web)
        })
        .unwrap();
    for imported in [false, true] {
        let err = store
            .write(HUMAN, false, |c| {
                if imported {
                    c.import_dependency(("web", "old-1"), ("api", "old-1"))
                } else {
                    c.dep_add(&web, &api)
                }
            })
            .unwrap_err();
        assert_eq!(err.code(), Code::Cycle);
    }
    store
        .write(HUMAN, false, |c| {
            c.close(&api, "done", None, false)?;
            assert!(c.query_matches(&web, "ready")?);
            c.reopen(&api, None)?;
            assert!(!c.query_matches(&web, "ready")?);
            c.dep_rm(&api, &web)?;
            c.claim(&web, ClaimOpts::default())?;
            Ok(())
        })
        .unwrap();
}

#[test]
fn incomplete_candidate_edges_never_disappear_from_eligibility() {
    let (_dir, mut store) = setup();
    store
        .write(HUMAN, true, |c| {
            let done = c.create(filing(None))?;
            c.close(&done, "done", None, false)?;
            // Model an incomplete import before the deferred FK check at commit.
            c.conn.pragma_update(None, "defer_foreign_keys", true)?;
            for mode in [trk_core::model::BlockerMode::All, trk_core::model::BlockerMode::Any] {
                let id = c.create(NewIssue {
                    blocker_mode: mode,
                    blocked_by: vec![done.clone()],
                    ..filing(Some(checkout("web")))
                })?;
                c.conn.execute(
                    "INSERT INTO dep (src, dst, created_by, created_at) VALUES ('lost', ?1, ?2, ?3)",
                    [&id, HUMAN, &c.ts()],
                )?;
                assert_eq!(c.blocked_by(&id)?, ["lost"]);
                assert!(!c.query_matches(&id, "ready")?);
                assert!(c.query_matches(&id, "blocked")?);
                assert_eq!(c.claim(&id, ClaimOpts::default()).unwrap_err().code(), Code::Blocked);
                let err = c.show(&id, With::parse("deps")).unwrap_err();
                assert_eq!(err.code(), Code::DbCorrupt);
                assert!(err.message().contains("lost"));
            }
            assert!(c.list("ready", None, None)?.is_empty());
            Ok(())
        })
        .unwrap();
}
