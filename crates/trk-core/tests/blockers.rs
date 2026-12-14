use trk_core::dashboard::Group;
use trk_core::model::BlockerMode;
use trk_core::ops::{ClaimOpts, NewIssue, WaitOpts};
use trk_core::view::With;
use trk_core::{Code, Store, StoreOpts};

const HUMAN: &str = "human:blockers@example.com";

#[test]
fn blocker_modes_agree_across_readiness_claims_and_dashboard() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::install(&dir.path().join("trk.db"), StoreOpts::default()).unwrap();
    let states = ["open", "claimed", "waiting", "done", "abandoned"];
    let cases = std::iter::once(Vec::new()).chain(
        states
            .into_iter()
            .flat_map(|a| states.into_iter().map(move |b| vec![a, b])),
    );
    for states in cases {
        let blockers = store
            .write(HUMAN, false, |c| {
                states
                    .iter()
                    .map(|state| {
                        let id = c.create(NewIssue {
                            title: format!("Foundation {state}"),
                            ..Default::default()
                        })?;
                        match *state {
                            "claimed" | "waiting" => {
                                c.claim(&id, ClaimOpts::default())?;
                                if *state == "waiting" {
                                    c.wait(
                                        &id,
                                        WaitOpts {
                                            reason: Some("Pending foundation".into()),
                                            ..Default::default()
                                        },
                                    )?;
                                }
                            }
                            "done" | "abandoned" => c.close(&id, state, None, false)?,
                            _ => {}
                        }
                        Ok(id)
                    })
                    .collect::<trk_core::error::Result<Vec<_>>>()
            })
            .unwrap();
        for mode in [BlockerMode::All, BlockerMode::Any] {
            let expected = states.is_empty()
                || match mode {
                    BlockerMode::All => states.iter().all(|s| *s == "done"),
                    BlockerMode::Any => states.contains(&"done"),
                };
            let id = store
                .write(HUMAN, false, |c| {
                    c.create(NewIssue {
                        title: format!("Dependent {mode:?}"),
                        blocker_mode: mode,
                        blocked_by: blockers.clone(),
                        ..Default::default()
                    })
                })
                .unwrap();
            let before = store
                .read(None, |c| {
                    blockers
                        .iter()
                        .map(|b| c.issue(b))
                        .collect::<trk_core::error::Result<Vec<_>>>()
                })
                .unwrap();
            store
                .read(None, |c| {
                    let shown = c.show(&id, With::parse("deps"))?;
                    assert_eq!(shown["blocker_mode"], mode.as_str());
                    assert_eq!(shown["derived"]["ready"], expected, "{mode:?} {states:?}");
                    let blocked = shown["derived"]["blocked_by"].as_array().unwrap();
                    assert_eq!(blocked.is_empty(), expected);
                    assert_eq!(
                        blocked.len(),
                        if expected {
                            0
                        } else {
                            states.iter().filter(|s| **s != "done").count()
                        }
                    );
                    if !states.is_empty() {
                        assert_eq!(
                            shown["derived"]["progress"]["closed"],
                            states.iter().filter(|s| **s == "done").count()
                        );
                    }
                    assert_eq!(
                        c.list("ready", None, None)?.iter().any(|i| i.id == id),
                        expected
                    );
                    let ready: bool = c.conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM ready WHERE id = ?1)",
                        [&id],
                        |row| row.get(0),
                    )?;
                    assert_eq!(ready, expected, "{mode:?} {states:?}");
                    assert_eq!(
                        c.list("blocked", None, None)?.iter().any(|i| i.id == id),
                        !expected
                    );
                    let dash = c.dashboard(0, &|_, _, _| None)?;
                    let row = dash.issues.iter().find(|i| i.id == id).unwrap();
                    assert_eq!(row.blocker_mode, mode);
                    assert_eq!(
                        row.group,
                        if expected {
                            Group::Ready
                        } else {
                            Group::Blocked
                        }
                    );
                    Ok(())
                })
                .unwrap();
            let claim = store.write(HUMAN, true, |c| c.claim(&id, ClaimOpts::default()));
            if expected {
                claim.unwrap();
            } else {
                assert_eq!(
                    claim.unwrap_err().code(),
                    Code::Blocked,
                    "{mode:?} {states:?}"
                );
            }
            let after = store
                .read(None, |c| {
                    blockers
                        .iter()
                        .map(|b| c.issue(b))
                        .collect::<trk_core::error::Result<Vec<_>>>()
                })
                .unwrap();
            assert_eq!(
                before, after,
                "satisfying a dependent must not modify its alternatives"
            );
        }
    }
}
