use super::*;
use trk_core::execution::Kind;
use trk_core::model::OnPass;
use trk_core::waits::{GatePurpose, GateSchedule, GatedWait};

fn check<'a>(snapshot: &'a Value, id: &str) -> &'a Value {
    snapshot["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["issue_id"] == id)
        .unwrap()
}

fn pretty(e: &Fixture, args: &[&str]) -> String {
    let output = e
        .command(env!("CARGO_BIN_EXE_trk"), &e.root)
        .args(["--format", "pretty"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn set_limits(e: &Fixture) -> impl Fn(usize) + use<> {
    let config = e.root.join("tracker/config.toml");
    let base = fs::read_to_string(&config).unwrap();
    move |n| {
        fs::write(
            &config,
            format!("{base}\n[queue]\nconcurrency = {n}\n[queue.pools]\nbuild = 1\n"),
        )
        .unwrap();
    }
}

#[test]
fn concurrent_reads_keep_cross_repo_holders_fifo_and_capacity_without_dispatch() {
    let e = setup();
    let limits = set_limits(&e);
    limits(5);
    for id in ["00003", "00004", "00005", "00006", "00007"] {
        e.create(&e.root.join("one"), ".", "Contender", &["--id", id]);
    }
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        trk_core::StoreOpts::default(),
    )
    .unwrap();
    let pid = i64::from(std::process::id());
    let host = trk_core::system::hostname();
    let (build, other) = store.write(OWNER, false, |c| {
        for (id, locks, pool) in [
            ("00001", vec!["resource:publish", "resource:shared"], None),
            ("00002", vec!["resource:publish"], Some("build")),
            ("00003", vec![], Some("build")),
            ("00004", vec![], Some("github")),
            ("00005", vec!["resource:shared"], None),
            ("00006", vec!["global"], None),
            ("00007", vec![], None),
        ] {
            c.claim(id, ClaimOpts {terminal: Some(format!("private-destination-{id}")), ..Default::default()})?;
            c.wait_gated(id, "private-work", GatedWait {
                gate: "publish".into(), definition_fingerprint: "fixture".into(),
                inputs: json!({"token":"private-input"}), context: json!({}),
                handler: json!({"argv":["private-command"]}), display: trk_core::gate::DisplaySchema::default(),
                schedule: GateSchedule {interval_seconds: 60, timeout_ms: 40000,
                    next_check_at: if id == "00007" {"2099-01-01T00:00:00Z"} else {"2020-01-01T00:00:00Z"}.into(), deadline: None},
                on_pass: OnPass::Close, purpose: GatePurpose::Completion,
                obligations: json!({"requirements":{"locks":locks,"locks_defaulted":false,"pool":pool}}),
            })?;
        }
        c.check_watch_register(pid, host)?;
        c.check_lock_take(pid, host)?;
        let reserve = |id| c.reserve_execution(id, Kind::Gate, c.accepted_wait(id)?.as_ref());
        let build = reserve("00002")?;
        build.phase(c, "running", None)?;
        let other = reserve("00004")?;
        // Older intake is ahead of a later arrival that sorts first by ID.
        let first = c.accepted_wait("00003")?.unwrap();
        let next = c.accepted_wait("00001")?.unwrap();
        c.publish_intake([first.wait_id.as_str(), next.wait_id.as_str()].into_iter())?;
        Ok((build, other))
    }).unwrap();
    let (_server, origin) = serve(&e);
    let token = human(&e, &origin);
    let api = local(&e, "scheduler");
    assert_eq!(api["global"], json!({"used":2,"limit":5}));
    assert_eq!(api["pools"]["build"], json!({"used":1,"limit":1}));
    assert_eq!(api["counts"]["running"], 2);
    assert_eq!(api["operations"][0]["stage"], "running");
    assert_eq!(api["operations"][0]["timeout_ms"], 40000);
    assert!(api["operations"][0]["elapsed_ms"].is_number());
    assert!(api["operations"][0]["repository_id"].is_string());
    assert_ne!(
        api["operations"][0]["repository_id"],
        check(&api, "00001")["repository_id"]
    );
    for (id, order, kind, key, holder) in [
        ("00003", 1, "pool_capacity", "build", "00002"),
        ("00001", 2, "lock", "resource:publish", "00002"),
        ("00005", 3, "fairness", "resource:shared", "00001"),
    ] {
        let admission = &check(&api, id)["admission"];
        assert_eq!(admission["order"], order);
        assert_eq!(
            admission["blockers"],
            json!([{"kind":kind,"key":key,"holders":[holder]}])
        );
        assert_eq!(
            local(&e, &format!("issues/{id}"))["waiting"]["admission"],
            *admission
        );
        assert_eq!(
            e.trk(&e.root, &["show", id])["waiting"]["admission"],
            *admission
        );
        let detail = pretty(&e, &["show", id]);
        assert!(detail.contains(holder) && detail.contains(key), "{detail}");
    }
    assert_eq!(
        check(&api, "00006")["admission"]["blockers"][0]["holders"],
        json!(["00002", "00004"])
    );
    assert_eq!(check(&api, "00007")["phase"], "scheduled");
    assert!(!api.to_string().contains("private-"));
    for cmd in ["status", "locks", "schedule"] {
        let data = e.trk(&e.root, &["queue", cmd]);
        assert_eq!(data["scheduler"]["checks"], api["checks"]);
        assert_eq!(data["scheduler"]["pools"], api["pools"]);
        assert!(!data.to_string().contains("private-"));
        let text = pretty(&e, &["queue", cmd]);
        for fragment in [
            "00002",
            "00004",
            "resource:publish",
            "build",
            "fairness",
            "2099-01-01",
        ] {
            assert!(text.contains(fragment), "{cmd} lacks {fragment}: {text}");
        }
    }
    let dash = e.trk(&e.root.join("one"), &["dashboard", "--repo", "."]);
    assert_eq!(dash["queue"]["scheduler"]["checks"], api["checks"]);
    let rows = dash["issues"].as_array().unwrap();
    assert!(
        rows.iter()
            .all(|r| r["id"] != "00002" && r["attention"] == json!([])),
        "{rows:?}"
    );
    let automation = request(&mut curl(&e, SOCKET, "automation"), &token, 200);
    assert_eq!(automation["queue"]["scheduler"]["checks"], api["checks"]);
    assert_eq!(automation["queue"]["enabled"], false);
    assert_eq!(
        store
            .read(None, |c: &trk_core::Ctx<'_>| c.executions())
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        store
            .conn()
            .query_row(
                "SELECT count(*) FROM event WHERE json_type(payload,'$.gate_attempt') IS NOT NULL",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );

    limits(3);
    assert_eq!(
        check(&local(&e, "scheduler"), "00001")["admission"]["blockers"][0]["kind"],
        "deadline_lane"
    );
    limits(2);
    assert_eq!(
        check(&local(&e, "scheduler"), "00001")["admission"]["blockers"][0]["kind"],
        "global_capacity"
    );
    automation::browser(&e, &origin, "capacity");
    limits(5);
    store.write(OWNER, false, |c| build.release(c)).unwrap();
    let released = local(&e, "scheduler");
    assert_eq!(released["pools"]["build"]["used"], 0);
    for id in ["00001", "00003", "00005"] {
        assert_eq!(check(&released, id)["admission"]["blockers"], json!([]));
    }
    store
        .write(OWNER, false, |c| {
            other.release(c)?;
            c.reserve_execution("00006", Kind::Gate, c.accepted_wait("00006")?.as_ref())?;
            Ok(())
        })
        .unwrap();
    let exclusive = local(&e, "scheduler");
    assert_eq!(
        check(&exclusive, "00003")["admission"]["blockers"],
        json!([{"kind":"lock","key":"global","holders":["00006"]}])
    );
    store
        .write(OWNER, false, |c| c.check_lock_release(pid))
        .unwrap();
    let interrupted = local(&e, "scheduler");
    assert_eq!(interrupted["global"]["used"], 0);
    assert_eq!(interrupted["operations"][0]["recovery"], true);
    assert_eq!(
        check(&interrupted, "00001")["admission"]["blockers"][0]["kind"],
        "recovery"
    );
    assert_eq!(check(&interrupted, "00001")["admission"]["order"], 1);
    automation::browser(&e, &origin, "recovery");
}
