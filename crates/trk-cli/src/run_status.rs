//! Read-only observations of a durable run, independent of its claim and wait.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{Value, json};
use trk_core::dashboard::CheckSchedule;
use trk_core::error::{Code, Result};
use trk_core::model::{Claim, State};
use trk_core::run::RunRecord;
use trk_core::view::WaitingView;

use crate::env::Env;

#[derive(Debug, Clone, Serialize)]
pub(crate) struct RunStatus {
    #[serde(flatten)]
    pub record: RunRecord,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_dir: Option<Value>,
    pub claim_authority: String,
    pub waiting: Option<WaitingView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<trk_core::view::RestorationResult>,
    pub terminal_presence: Option<bool>,
    pub harness_ready: Option<bool>,
    /// Reported activity, never readiness, authority, or delivery evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub harness_activity: Option<String>,
    pub recovery: Option<String>,
    pub delivery: Value,
}

#[derive(Default)]
struct RetainedHistory {
    workspace: Option<Value>,
    session_dir: Option<Value>,
    wake: Option<Value>,
}

fn read_retained_history(
    c: &trk_core::Ctx<'_>,
    issue_id: &str,
    run_index: impl Fn(&str) -> Option<usize>,
    history: &mut [RetainedHistory],
) -> Result<()> {
    // Wake notes outlive the bounded condition journal. Only claim and reopen
    // events change their owner; a release does not erase the last claim.
    let claims: HashMap<_, _> = c
        .claims(issue_id)?
        .into_iter()
        .filter_map(|claim| Some((claim.id, run_index(claim.run_id.as_deref()?)?)))
        .collect();
    let mut owner = None;
    for mut event in c.events(issue_id)? {
        match event.op.as_str() {
            "set" => {
                if let Some(index) = event.payload["launch_plan"]["run_id"]
                    .as_str()
                    .and_then(&run_index)
                {
                    let entry = &mut history[index];
                    let plan = &mut event.payload["launch_plan"];
                    entry.workspace = Some(plan["workspace"].take());
                    entry.session_dir = Some(plan["identity"]["session_dir"].take());
                }
            }
            "claim" => {
                owner = event.payload["claim"]
                    .as_i64()
                    .and_then(|claim| claims.get(&claim).copied());
            }
            "reopen" => owner = None,
            "note" => {
                if let Some(index) = owner
                    && event.payload["wake"].is_object()
                {
                    history[index].wake = Some(event.payload["wake"].take());
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Assemble one issue's runs in store order. Web history probes only the
/// selected session; CLI history also inspects historical terminals.
pub(crate) fn inspect_history(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    records: Vec<RunRecord>,
    state: State,
    claim: Option<&Claim>,
    probe_history: bool,
) -> Result<Vec<RunStatus>> {
    let Some(first) = records.first() else {
        return Ok(Vec::new());
    };
    let mut history: Vec<_> = std::iter::repeat_with(RetainedHistory::default)
        .take(records.len())
        .collect();
    {
        let indices: HashMap<_, _> = records
            .iter()
            .enumerate()
            .map(|(index, record)| (record.id.as_str(), index))
            .collect();
        read_retained_history(
            c,
            &first.issue_id,
            |id| indices.get(id).copied(),
            &mut history,
        )?;
    }
    records
        .into_iter()
        .zip(history)
        .map(|(record, retained)| {
            let probe = probe_history || claim.is_some_and(|claim| is_session(&record, claim));
            inspect_record(
                env,
                c,
                record,
                state,
                claim,
                retained,
                InspectOptions {
                    probe,
                    schedule: None,
                },
            )
        })
        .collect()
}

fn is_session(record: &RunRecord, claim: &Claim) -> bool {
    record.ended_at.is_none()
        && claim.run_id.as_ref() == Some(&record.id)
        && claim.authority_generation == Some(record.authority_generation)
}

/// Inspect only the recorded launcher and harness identity. A failed RPC is an
/// unknown observation, never evidence that a terminal or harness has exited.
pub(crate) fn inspect(env: &Env, c: &trk_core::Ctx<'_>, record: RunRecord) -> Result<RunStatus> {
    inspect_with_probes(env, c, record, true, None)
}

pub(crate) fn inspect_with_probes(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    record: RunRecord,
    probe: bool,
    schedule: Option<&CheckSchedule>,
) -> Result<RunStatus> {
    let issue = c.issue(&record.issue_id)?;
    let claim = c.session_claim(&record.issue_id)?;
    let mut retained = RetainedHistory::default();
    read_retained_history(
        c,
        &record.issue_id,
        |id| (id == record.id.as_str()).then_some(0),
        std::slice::from_mut(&mut retained),
    )?;
    inspect_record(
        env,
        c,
        record,
        issue.state,
        claim.as_ref(),
        retained,
        InspectOptions { probe, schedule },
    )
}

struct InspectOptions<'a> {
    probe: bool,
    schedule: Option<&'a CheckSchedule>,
}

fn inspect_record(
    env: &Env,
    c: &trk_core::Ctx<'_>,
    record: RunRecord,
    state: State,
    claim: Option<&Claim>,
    retained: RetainedHistory,
    InspectOptions { probe, schedule }: InspectOptions<'_>,
) -> Result<RunStatus> {
    let session = claim.filter(|claim| is_session(&record, claim) && claim.actor == record.actor);
    let claim_authority =
        match session.filter(|claim| state == State::Claimed && claim.released_at.is_none()) {
            Some(claim)
                if claim.lease_until.as_deref().is_some_and(|until| {
                    until.parse::<jiff::Timestamp>().is_ok_and(|until| {
                        c.ts()
                            .parse::<jiff::Timestamp>()
                            .is_ok_and(|now| until <= now)
                    })
                }) =>
            {
                "expired"
            }
            Some(_) => "claimed",
            None => "none",
        };
    let waiting = if state == State::Waiting && session.is_some() {
        match schedule {
            Some(schedule) => schedule.waiting.get(record.issue_id.as_str()).cloned(),
            None => c.check_schedule()?.waiting.remove(record.issue_id.as_str()),
        }
    } else {
        None
    };
    let cause = session
        .map(|claim| c.restoration_cause(&record.issue_id, claim.id))
        .transpose()?
        .flatten();
    let result = c.restoration_result(cause.as_ref())?;

    let (terminal_presence, launcher_recovery) = if !probe {
        (None, None)
    } else if record.worker.is_some() && c.worker_route_unconfirmed(&record.id)? {
        (None, Some("The launcher has not confirmed the worker terminal. Inspect the launch before taking recovery action.".into()))
    } else if let Some(rex) = &record.rex {
        (crate::rex::terminal_presence(rex), None)
    } else {
        match crate::launcher::for_run(env, c, &record) {
            Ok(Some(launcher)) if !launcher.is_rex() => (
                crate::run::session_alive(
                    &launcher,
                    record.host.as_deref(),
                    record.terminal.as_deref(),
                ),
                None,
            ),
            Ok(Some(_)) => (
                None,
                Some("Cannot inspect this Rex run without its recorded terminal binding.".into()),
            ),
            Ok(None) => (
                None,
                record.terminal.as_ref().map(|_| {
                    "No recorded launcher profile; inspect the original terminal directly.".into()
                }),
            ),
            Err(error) if error.code() == Code::ConfigInvalid => (
                None,
                Some(format!(
                    "Restore the recorded launcher profile {:?} to inspect this run: {}",
                    record.launcher,
                    error.message(),
                )),
            ),
            Err(error) => return Err(error),
        }
    };
    let retired = c.host_managed(&record.id)?
        || record.harness.as_deref() == Some("pi-host")
        || record.omp.is_some();
    let harness_activity =
        if !retired && record.ended_at.is_none() && terminal_presence == Some(true) {
            record.rex.as_ref().and_then(|rex| {
                record
                    .harness
                    .as_deref()
                    .and_then(|harness| crate::rex::harness_activity(rex, harness))
            })
        } else {
            None
        };
    let (harness_ready, recovery) = if record.ended_at.is_some() {
        (retired.then_some(false), launcher_recovery)
    } else if retired {
        (
            Some(false),
            Some(format!(
                "This run used a removed embedded host or OMP extension. Its history is inspection-only; terminal text cannot restore it. Inspect retained delivery receipts before asking a human to reopen/release {} and start a tracked replacement.",
                record.issue_id,
            )),
        )
    } else if claim_authority == "expired" {
        let mut advice = String::from(
            "Claim lease expired; terminal presence does not restore authority. Stop claimant work and inspect the current issue and recorded run before choosing a next step; lease expiry alone does not establish recovery or justify a replacement.",
        );
        if let Some(route) = launcher_recovery {
            advice.push(' ');
            advice.push_str(&route);
        }
        (None, Some(advice))
    } else {
        let recovery = launcher_recovery.or_else(|| {
            (terminal_presence == Some(false)).then(|| format!(
                "Recorded terminal is gone. Inspect the run and its delivery receipts before asking a human to reopen/release {} and start a tracked replacement.",
                record.issue_id,
            ))
        });
        (None, recovery)
    };

    let RetainedHistory {
        workspace,
        session_dir,
        wake,
    } = retained;
    let delivery = json!({"inbox": c.inbox_messages(&record.id)?, "wake": wake});
    Ok(RunStatus {
        record,
        workspace,
        session_dir,
        claim_authority: claim_authority.into(),
        waiting,
        cause,
        result,
        terminal_presence,
        harness_ready,
        harness_activity,
        recovery,
        delivery,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use trk_core::config::{ConfigDir, UserConfig};
    use trk_core::ops::{CheckResult, CheckRun, ClaimOpts, NewIssue, WaitOpts};
    use trk_core::system::hostname;
    use trk_core::wake::{WakeDisposition, WakeStatus};
    use trk_core::{Store, StoreOpts};

    const HUMAN: &str = "human:diagnostics@example.test";
    const AGENT: &str = "agent:omp:diagnostics";

    fn fixture(probe: &str) -> (tempfile::TempDir, Store, Env, RunRecord) {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("trk.db");
        let mut store = Store::install(
            &db,
            StoreOpts {
                now: Some("2026-11-20T10:00:00Z".parse().unwrap()),
                ..Default::default()
            },
        )
        .unwrap();
        let issue = store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: "Inspect a retained managed run".into(),
                    ..Default::default()
                })
            })
            .unwrap();
        let run = store
            .write(AGENT, false, |c| {
                let attempt = c
                    .reserve_worker(
                        "pool",
                        1,
                        &issue,
                        ClaimOpts {
                            host: hostname().map(str::to_owned),
                            launcher: Some("recorded".into()),
                            terminal: Some("owned-terminal".into()),
                            ..Default::default()
                        },
                    )?
                    .unwrap();
                c.run_record(&attempt.run_id)
            })
            .unwrap();
        let env = Env {
            loc: crate::env::Location {
                root: dir.path().into(),
                home: trk_core::context::TrackerHome::new(dir.path().into()),
                git: None,
                project_git: None,
            },
            config: ConfigDir::new(dir.path()),
            user: UserConfig::default(),
            schema2: crate::schema2::Schema2::from_text(
                &ConfigDir::new(dir.path()),
                &format!("schema = 2\n[launcher.profiles.recorded]\nexists = [\"{probe}\"]\n"),
            )
            .unwrap(),
            actor: Some(HUMAN.into()),
            caller: None,
        };
        (dir, store, env, run)
    }

    #[test]
    fn user_pin_survives_an_overlay_but_not_conflicting_history() {
        let (dir, mut store, env, run) = fixture("true");
        let profile = crate::launcher::for_claim(&env, run.launcher.as_deref())
            .unwrap()
            .unwrap();
        let plan = json!({"launch_plan": {
            "run_id": run.id,
            "identity": {"launcher": run.launcher, "launcher_pin": crate::launcher::pin(&env, &profile, None).unwrap()},
        }});
        store
            .write(AGENT, false, |c| {
                c.event(Some(&run.issue_id), "set", plan.clone())
            })
            .unwrap();
        std::fs::write(
            dir.path().join("config.toml"),
            "schema = 2\n[launcher.profiles.recorded]\nexists = ['true']\n",
        )
        .unwrap();
        let repo = dir.path().join("other");
        std::fs::create_dir_all(repo.join(".trk")).unwrap();
        crate::env::git(&repo, &["init", "-q"]).unwrap();
        std::fs::write(
            repo.join(".trk/config.toml"),
            "schema = 2\n[launcher.profiles.recorded]\nexists = ['false']\n",
        )
        .unwrap();
        let checkout = trk_core::repository::Checkout::discover(&repo).unwrap();
        let overlay = env.for_repository(&checkout).unwrap();
        let status = store
            .read(None, |c| inspect(&overlay, c, c.run_record(&run.id)?))
            .unwrap();
        assert_eq!(status.terminal_presence, Some(true));
        assert_eq!(
            crate::launcher::recorded(&overlay, Some(&run.id), Some("recorded"))
                .unwrap()
                .unwrap()
                .exists("owned-terminal"),
            Some(true)
        );
        let mut conflict = plan;
        conflict["launch_plan"]["identity"]["launcher"] = json!("other");
        store
            .write(AGENT, false, |c| {
                c.event(Some(&run.issue_id), "set", conflict)
            })
            .unwrap();
        let status = store
            .read(None, |c| inspect(&overlay, c, c.run_record(&run.id)?))
            .unwrap();
        assert_eq!(status.terminal_presence, None);
        assert!(status.recovery.unwrap().contains("ambiguous"));
    }

    #[test]
    fn legacy_repository_pin_disambiguates_a_shadowed_profile_without_fallback() {
        use sha2::{Digest, Sha256};

        let (dir, mut store, env, _) = fixture("false");
        std::fs::write(
            dir.path().join("config.toml"),
            "schema = 2\n[launcher.profiles.recorded]\nexists = ['false']\n",
        )
        .unwrap();
        let repo = dir.path().join("legacy");
        std::fs::create_dir_all(repo.join(".trk")).unwrap();
        crate::env::git(&repo, &["init", "-q"]).unwrap();
        let overlay = repo.join(".trk/config.toml");
        std::fs::write(
            &overlay,
            "schema = 2\n[launcher.profiles.recorded]\nexists = ['true']\n",
        )
        .unwrap();
        let checkout = trk_core::repository::Checkout::discover(&repo).unwrap();
        let id = store
            .write(HUMAN, false, |c| {
                c.create(NewIssue {
                    title: "Legacy checkout session".into(),
                    repository: Some(checkout),
                    ..Default::default()
                })
            })
            .unwrap();
        let run = store
            .write("agent:omp:legacy", false, |c| {
                let claim = c.claim(
                    &id,
                    ClaimOpts {
                        host: hostname().map(str::to_owned),
                        launcher: Some("recorded".into()),
                        terminal: Some("legacy-terminal".into()),
                        ..Default::default()
                    },
                )?;
                c.prepare_run(claim.id, trk_core::run::RunOpts::default())
            })
            .unwrap();
        let status = |store: &Store| {
            store
                .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
                .unwrap()
        };
        let ambiguous = status(&store);
        assert_eq!(ambiguous.terminal_presence, None);
        assert!(ambiguous.recovery.unwrap().contains("ambiguous"));

        // The previous on-disk format hashed only the eight control fields.
        let digest = Sha256::digest(br#"[null,null,null,null,["true"],null,null,null]"#);
        let pin = format!("sha256:{}", data_encoding::HEXLOWER.encode(&digest));
        store
            .write(HUMAN, false, |c| {
                c.event(
                    Some(&id),
                    "set",
                    json!({"launch_plan": {
                        "run_id": run.id,
                        "identity": {"launcher": "recorded", "repository_launcher": pin},
                    }}),
                )
            })
            .unwrap();
        assert_eq!(status(&store).terminal_presence, Some(true));
        std::fs::remove_file(overlay).unwrap();
        let missing = status(&store);
        assert_eq!(missing.terminal_presence, None);
        assert!(missing.recovery.unwrap().contains("missing"));
    }

    #[test]
    fn waiting_and_terminal_absence_remain_independent_across_read_models() {
        let (_dir, mut store, env, run) = fixture("false");
        store
            .write(AGENT, false, |c| {
                let attempt = c.worker_attempts("pool")?.remove(0);
                c.worker_phase(&attempt.id, "launching")?;
                c.worker_phase(&attempt.id, "started")?;
                c.wait(
                    &run.issue_id,
                    WaitOpts {
                        reason: Some("a human decision".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let before = store.read(None, |c| c.events(&run.issue_id)).unwrap();
        let status = store
            .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
            .unwrap();
        assert_eq!(status.claim_authority, "none");
        assert_eq!(status.terminal_presence, Some(false));
        assert_eq!(status.harness_ready, None);
        assert_eq!(
            status.waiting.as_ref().unwrap().reason.as_deref(),
            Some("a human decision")
        );
        assert!(
            status
                .recovery
                .as_deref()
                .unwrap()
                .contains("tracked replacement")
        );

        let dashboard = trk_app::snapshot(&store, &env, None).unwrap();
        let session = dashboard
            .issues
            .iter()
            .find(|issue| issue.id == run.issue_id.as_str())
            .unwrap()
            .session
            .as_ref()
            .unwrap();
        let expected = serde_json::to_value(&status).unwrap();
        let waiting = &expected["waiting"];
        assert_eq!(waiting["kind"], "manual");
        assert_eq!(waiting["pending_work"], "a human decision");
        assert!(waiting["wait_id"].is_string());
        assert!(waiting["revision"].is_i64());
        for field in [
            "reason",
            "gate",
            "condition",
            "on_pass",
            "interval",
            "schedule",
            "next_run_at",
            "last_run_at",
            "last_exit",
            "due",
            "phase",
        ] {
            assert!(waiting.get(field).is_none(), "{field}: {waiting}");
        }
        let decoded: WaitingView = serde_json::from_value(waiting.clone()).unwrap();
        assert_eq!(decoded.reason.as_deref(), Some("a human decision"));
        assert_eq!(serde_json::to_value(decoded).unwrap(), *waiting);
        assert_eq!(session.diagnostics.as_ref(), Some(&expected));
        let worker = dashboard
            .workers
            .iter()
            .find(|worker| worker.worker == "pool")
            .unwrap();
        assert_eq!(worker.owned, 1, "disconnection does not end ownership");
        assert_eq!(worker.occupied, 0, "waiting releases execution capacity");
        assert_eq!(worker.attempts[0]["diagnostics"], expected);
        let crate::render::Out::Text(_, sessions) = crate::run::sessions(&env).unwrap() else {
            panic!("sessions must retain its serializable text output");
        };
        assert_eq!(sessions[0]["diagnostics"], expected);
        assert_eq!(
            store.read(None, |c| c.events(&run.issue_id)).unwrap(),
            before
        );
    }

    fn gated_wait() -> trk_core::waits::GatedWait {
        use trk_core::model::OnPass;
        use trk_core::waits::{GatePurpose, GateSchedule, GatedWait};

        GatedWait {
            gate: "fixture.gates.publish".into(),
            definition_fingerprint: "fixture".into(),
            inputs: json!({}),
            context: json!({}),
            handler: json!({}),
            display: trk_core::gate::DisplaySchema::default(),
            schedule: GateSchedule {
                interval_seconds: 60,
                timeout_ms: 40_000,
                next_check_at: "2026-11-20T10:00:00Z".into(),
                deadline: None,
            },
            on_pass: OnPass::Close,
            purpose: GatePurpose::Completion,
            obligations: json!({
                "requirements": {"locks": ["resource:publish"], "locks_defaulted": false}
            }),
        }
    }

    #[test]
    fn dashboard_projects_the_global_schedule_for_worker_and_other_waits() {
        use trk_core::execution::Kind;
        use trk_core::repository::Checkout;

        fn row<'a>(dashboard: &'a Value, run: &RunRecord) -> Option<&'a Value> {
            dashboard["issues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|issue| issue["id"].as_str() == Some(run.issue_id.as_str()))
        }

        let (dir, mut store, env, worker) = fixture("true");
        let repo = dir.path().join("visible");
        std::fs::create_dir(&repo).unwrap();
        crate::env::git(&repo, &["init", "-q"]).unwrap();
        let checkout = Checkout::discover(&repo).unwrap();
        let (ordinary, manual) = store
            .write(AGENT, false, |c| {
                c.wait_gated(&worker.issue_id, "Publish outside the filter", gated_wait())?;
                let make_run = |title: &str| {
                    let id = c.create(NewIssue {
                        title: title.into(),
                        repository: Some(checkout.clone()),
                        ..Default::default()
                    })?;
                    let claim = c.claim(&id, ClaimOpts::default())?;
                    c.prepare_run(claim.id, trk_core::run::RunOpts::default())
                };
                let ordinary = make_run("Contending gated wait")?;
                c.wait_gated(
                    &ordinary.issue_id,
                    "Wait for the publish lock",
                    gated_wait(),
                )?;
                let manual = make_run("Manual wait")?;
                c.wait(
                    &manual.issue_id,
                    WaitOpts {
                        reason: Some("Make a decision".into()),
                        ..Default::default()
                    },
                )?;
                Ok((ordinary, manual))
            })
            .unwrap();
        store
            .write(HUMAN, false, |c| {
                let pid = i64::from(std::process::id());
                c.check_watch_register(pid, hostname())?;
                c.check_lock_take(pid, hostname())?;
                let wait = c.accepted_wait(&worker.issue_id)?;
                c.reserve_execution(&worker.issue_id, Kind::Gate, wait.as_ref())?
                    .phase(c, "running", None)
            })
            .unwrap();

        let full = json!(trk_app::snapshot(&store, &env, None).unwrap());
        let filtered = json!(trk_app::snapshot(&store, &env, Some(&checkout)).unwrap());
        let expected = |run: &RunRecord| {
            json!(
                store
                    .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
                    .unwrap()
            )
        };
        assert_eq!(full["generated_at"], "2026-11-20T10:00:00Z");
        assert_eq!(full["generated_at"], filtered["generated_at"]);
        assert_eq!(
            full["queue"]["scheduler"]["checks"],
            filtered["queue"]["scheduler"]["checks"]
        );
        assert!(row(&filtered, &worker).is_none());
        for run in [&worker, &ordinary, &manual] {
            let issue = row(&full, run).unwrap();
            let status = expected(run);
            assert_eq!(issue["session"]["diagnostics"], status);
            assert_eq!(issue["waiting"], status["waiting"]);
            if run.id == worker.id {
                for snapshot in [&full, &filtered] {
                    assert_eq!(snapshot["workers"][0]["attempts"][0]["diagnostics"], status);
                }
            } else {
                assert_eq!(row(&filtered, run).unwrap(), issue);
            }
        }
        let ordinary = row(&filtered, &ordinary).unwrap();
        assert_eq!(ordinary["waiting"]["phase"], "queued");
        assert_eq!(
            ordinary["waiting"]["admission"]["blockers"],
            json!([{"kind": "lock", "key": "resource:publish", "holders": [worker.issue_id]}])
        );
        assert_eq!(
            row(&filtered, &manual).unwrap()["waiting"]["kind"],
            "manual"
        );
    }

    #[test]
    fn dashboard_classifies_managed_sessions_after_terminal_observations() {
        use trk_core::dashboard::Group;

        for (probe, presence) in [
            ("false", Some(false)),
            ("true", Some(true)),
            ("trk-nonexistent-diagnostic-probe", None),
        ] {
            let (_dir, mut store, mut env, worker) = fixture(probe);
            let (ordinary, runless) = store
                .write(AGENT, false, |c| {
                    let attempt = c.worker_attempts("pool")?.remove(0);
                    c.worker_phase(&attempt.id, "launching")?;
                    c.worker_phase(&attempt.id, "started")?;
                    let ordinary = c.create(NewIssue {
                        title: "Ordinary managed run".into(),
                        priority: Some("P1".into()),
                        ..Default::default()
                    })?;
                    let claim = c.claim(
                        &ordinary,
                        ClaimOpts {
                            host: hostname().map(str::to_owned),
                            launcher: Some("recorded".into()),
                            terminal: Some("ordinary-terminal".into()),
                            ..Default::default()
                        },
                    )?;
                    let run = c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
                    c.run_phase(&run.id, "launching")?;
                    c.run_phase(&run.id, "started")?;
                    let runless = c.create(NewIssue {
                        title: "Runless session".into(),
                        priority: Some("P0".into()),
                        ..Default::default()
                    })?;
                    c.claim(&runless, ClaimOpts::default())?;
                    Ok((ordinary, runless))
                })
                .unwrap();
            let before = store.read(None, |c| c.events(&worker.issue_id)).unwrap();
            let dashboard = trk_app::snapshot(&store, &env, None).unwrap();
            for id in [worker.issue_id.as_str(), ordinary.as_str()] {
                let issue = dashboard
                    .issues
                    .iter()
                    .find(|issue| issue.id == id)
                    .unwrap();
                let session = issue.session.as_ref().unwrap();
                assert_eq!(session.alive, presence);
                assert_eq!(
                    session.diagnostics.as_ref().unwrap()["terminal_presence"],
                    json!(presence)
                );
                assert_eq!(
                    issue.group,
                    if presence == Some(false) {
                        Group::Attention
                    } else {
                        Group::Running
                    },
                    "{probe}: {id}"
                );
                assert_eq!(issue.attention.is_empty(), presence != Some(false));
                assert!(
                    issue
                        .attention
                        .iter()
                        .all(|reason| !reason.contains("reap"))
                );
            }
            let absent = presence == Some(false);
            assert_eq!(dashboard.counts.attention, if absent { 2 } else { 0 });
            assert_eq!(dashboard.counts.running, if absent { 1 } else { 3 });
            let order: Vec<_> = dashboard
                .issues
                .iter()
                .map(|issue| issue.id.as_str())
                .collect();
            assert_eq!(
                order,
                if absent {
                    vec![
                        ordinary.as_str(),
                        worker.issue_id.as_str(),
                        runless.as_str(),
                    ]
                } else {
                    vec![
                        runless.as_str(),
                        ordinary.as_str(),
                        worker.issue_id.as_str(),
                    ]
                }
            );
            let runless = dashboard
                .issues
                .iter()
                .find(|issue| issue.id == runless)
                .unwrap();
            assert_eq!(runless.group, Group::Running);
            assert!(runless.session.as_ref().unwrap().run_id.is_none());
            assert_eq!(dashboard.etag, dashboard.content_etag().unwrap());
            assert_eq!(
                dashboard.etag,
                trk_app::snapshot(&store, &env, None).unwrap().etag
            );
            assert_eq!(
                store.read(None, |c| c.events(&worker.issue_id)).unwrap(),
                before
            );
            assert_eq!(dashboard.workers[0].occupied, 1);
            env.schema2 = crate::schema2::Schema2::from_text(
                &env.config,
                &format!(
                    "schema = 2\n[launcher.profiles.recorded]\nexists = [\"{}\"]\n",
                    if absent { "true" } else { "false" }
                ),
            )
            .unwrap();
            let changed = trk_app::snapshot(&store, &env, None).unwrap();
            assert_ne!(dashboard.etag, changed.etag);
            assert_eq!(changed.etag, changed.content_etag().unwrap());
            assert_eq!(changed.counts.attention, if absent { 0 } else { 2 });
        }
    }

    #[test]
    fn dashboard_does_not_suggest_reaping_uncertain_admissions() {
        use trk_core::dashboard::Group;

        for phase in ["reserved", "launching"] {
            for probe in ["false", "true", "trk-nonexistent-diagnostic-probe"] {
                let (_dir, mut store, env, run) = fixture(probe);
                if phase == "launching" {
                    store
                        .write(AGENT, false, |c| {
                            let attempt = c.worker_attempts("pool")?.remove(0);
                            c.worker_phase(&attempt.id, "launching")
                        })
                        .unwrap();
                }
                let before = store.read(None, |c| c.run_record(&run.id)).unwrap();
                let dashboard = trk_app::snapshot(&store, &env, None).unwrap();
                let issue = &dashboard.issues[0];
                assert_eq!(
                    issue.group,
                    if probe == "false" {
                        Group::Attention
                    } else {
                        Group::Running
                    }
                );
                assert!(
                    issue
                        .attention
                        .iter()
                        .all(|reason| !reason.contains("reap"))
                );
                assert_eq!(dashboard.workers[0].occupied, 1);
                assert!(
                    dashboard.workers[0]
                        .next_action
                        .contains("uncertain launch")
                );
                assert_eq!(store.read(None, |c| c.run_record(&run.id)).unwrap(), before);
                assert!(
                    store
                        .read(None, |c| c.active_claim(&run.issue_id))
                        .unwrap()
                        .is_some()
                );
            }
        }
    }

    #[test]
    fn terminal_presence_never_verifies_harness_or_restores_expired_authority() {
        for probe in ["true", "false", "trk-nonexistent-diagnostic-probe"] {
            let (_dir, mut store, env, _) = fixture(probe);
            let run = store
                .write(AGENT, false, |c| {
                    let issue = c.create(NewIssue {
                        title: "Ordinary managed lease".into(),
                        ..Default::default()
                    })?;
                    let claim = c.claim(
                        &issue,
                        ClaimOpts {
                            host: hostname().map(str::to_owned),
                            launcher: Some("recorded".into()),
                            terminal: Some("ordinary-terminal".into()),
                            ..Default::default()
                        },
                    )?;
                    c.prepare_run(claim.id, trk_core::run::RunOpts::default())
                })
                .unwrap();
            assert!(run.worker.is_none());
            store.opts.now = Some("2026-11-20T11:00:00Z".parse().unwrap());
            let status = store
                .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
                .unwrap();
            assert_eq!(
                status.terminal_presence,
                match probe {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                }
            );
            assert_eq!(status.harness_ready, None);
            assert_eq!(status.claim_authority, "expired");
            let advice = status.recovery.as_deref().unwrap();
            assert!(advice.contains("lease expired"), "{advice}");
            assert!(
                advice.contains("inspect the current issue and recorded run"),
                "{advice}"
            );
            assert!(!advice.contains("release"), "{advice}");
            assert!(!advice.contains("start a tracked replacement"), "{advice}");
            assert!(advice.contains("does not establish recovery"), "{advice}");
            assert!(
                store
                    .read(None, |c| c.active_claim(&run.issue_id))
                    .unwrap()
                    .is_some(),
                "read-only diagnostics must not sweep an expired lease"
            );
        }
    }

    #[test]
    fn ended_history_does_not_inherit_a_replacements_wait_or_authority() {
        let (_dir, mut store, env, first) = fixture("true");
        let wake = WakeDisposition {
            status: WakeStatus::DeliveryFailed,
            detail: "Original run delivery failed".into(),
            next_action: Some("Inspect the original run".into()),
        };
        store
            .write(HUMAN, false, |c| {
                c.check_run_record(
                    &first.issue_id,
                    CheckResult::Failed,
                    &CheckRun::default(),
                    0,
                    Some(&wake),
                )
            })
            .unwrap();
        store
            .write(AGENT, false, |c| c.run_session_ended())
            .unwrap();
        store
            .write("agent:omp:replacement", false, |c| {
                let claim = c.claim(&first.issue_id, ClaimOpts::default())?;
                c.prepare_run(claim.id, trk_core::run::RunOpts::default())?;
                c.wait(
                    &first.issue_id,
                    WaitOpts {
                        reason: Some("replacement's wait".into()),
                        ..Default::default()
                    },
                )
            })
            .unwrap();
        let replacement_wake = WakeDisposition {
            status: WakeStatus::GoneTerminal,
            detail: "Replacement terminal is gone".into(),
            next_action: None,
        };
        store
            .write(HUMAN, false, |c| {
                c.check_run_record(
                    &first.issue_id,
                    CheckResult::Failed,
                    &CheckRun::default(),
                    0,
                    Some(&replacement_wake),
                )
            })
            .unwrap();
        let status = store
            .read(None, |c| inspect(&env, c, c.run_record(&first.id)?))
            .unwrap();
        assert_eq!(status.claim_authority, "none");
        assert!(status.waiting.is_none());
        assert!(status.record.ended_at.is_some());
        assert_eq!(
            status.terminal_presence,
            Some(true),
            "history keeps its own terminal identity"
        );
        assert_eq!(status.harness_ready, None);
        assert_eq!(
            status.delivery["wake"],
            serde_json::to_value(wake).unwrap(),
            "a replacement's latest delivery must not overwrite retained run diagnostics"
        );
    }

    #[test]
    fn unavailable_probes_and_removed_profiles_leave_history_observable() {
        let (_dir, store, mut env, run) = fixture("trk-nonexistent-diagnostic-probe");
        let status = store
            .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
            .unwrap();
        assert_eq!(status.terminal_presence, None);
        assert_eq!(status.harness_ready, None);
        assert_eq!(status.claim_authority, "claimed");
        env.schema2.catalog.settings.launcher.profiles.clear();
        let status = store
            .read(None, |c| inspect(&env, c, c.run_record(&run.id)?))
            .unwrap();
        assert_eq!(status.terminal_presence, None);
        assert_eq!(status.record.launcher.as_deref(), Some("recorded"));
        assert!(
            status
                .recovery
                .as_deref()
                .unwrap()
                .contains("Restore the recorded launcher")
        );
    }
}
