use super::*;
use trk_core::StoreOpts;
use trk_core::ops::NewIssue;

pub(super) fn post(e: &Fixture, token: &str, path: &str, body: &Value, status: u16) -> Value {
    request(
        curl(e, SOCKET, path).args(["--json", &body.to_string()]),
        token,
        status,
    )
}

fn revision(e: &Fixture, id: &str) -> Value {
    local(e, &format!("issues/{id}"))["revision"].take()
}

#[test]
fn legacy_text_survives_metadata_edit_and_conversion_is_atomic() {
    let e = setup();
    // File a historical issue through the legacy domain contract.
    let text = "Literal {{ data }}\n@file = not a path";
    let mut store = Store::open(
        &e.root.join("tracker/trk.db"),
        StoreOpts {
            default_type: "research".into(),
            known_types: vec!["research".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let id = store
        .write(OWNER, false, |c| {
            c.create(NewIssue {
                title: "Legacy".into(),
                description: text.into(),
                ..Default::default()
            })
        })
        .unwrap();
    drop(store);
    let (_server, origin) = serve(&e);
    let actor = human(&e, &origin);
    let catalog = post(&e, &actor, "catalog", &json!({}), 200);
    let mut edit = json!({"edit":{"issue":id, "revision":revision(&e,&id),"catalog":catalog["catalog"],"priority":"P0"}});
    let show = || e.trk(&e.root, &["show", &id]);
    post(&e, &actor, "preview", &edit, 200);
    assert_eq!(show()["priority"], "P2");
    let request_id = key();
    operation(&e, &actor, &request_id, &edit, 200);
    let saved = show();
    assert_eq!(saved["description"], text);
    assert_eq!(saved["priority"], "P0");
    // Same payload with a new key is stale, but a retry replays the receipt.
    assert_eq!(
        operation(&e, &actor, &key(), &edit, 409)["error"]["code"],
        "stale_issue"
    );
    assert_eq!(operation(&e, &actor, &request_id, &edit, 200)["id"], id);
    edit["edit"]["revision"] = revision(&e, &id);
    edit["edit"]["answers"] = json!({"question":"Which?", "scope":"  "});
    operation(&e, &actor, &key(), &edit, 422);
    assert_eq!(show(), saved);
    edit["edit"]["answers"]["scope"] = json!(text);
    operation(&e, &actor, &key(), &edit, 200);
    assert_eq!(show()["description"], "");
    assert_eq!(show()["content"]["answers"]["scope"], text);
}

#[test]
fn checkout_binding_moves_type_changes_and_replay_after_catalog_loss() {
    let e = setup();
    let (_server, origin) = serve(&e);
    let actor = human(&e, &origin);
    let repo = e.init("elsewhere", "main");
    e.git(&repo, &["worktree", "add", "-q", "--detach", "../linked"]);
    let linked = e.root.join("linked");
    let select = |body| post(&e, &actor, "catalog", &body, 200);
    post(&e, &actor, "catalog", &json!({"checkout":"."}), 400);
    let independent = select(json!({}));
    let selected = select(json!({"checkout":linked}));
    assert_eq!(selected["checkout"], json!(repo));
    assert_eq!(selected["default_type"], "change");
    let mut create = json!({"create":{"catalog":selected["catalog"],"checkout":linked,"title":"Linked", "answers":{"scope":"x", "acceptance_criteria":"y"}}});
    post(&e, &actor, "preview", &create, 200);
    assert_eq!(e.inventory().as_array().unwrap().len(), 2);
    let key1 = key();
    let saved = operation(&e, &actor, &key1, &create, 200);
    let id = saved["id"].as_str().unwrap();
    crate::assert_id_format(id, Some("elsewhere"));
    let show = || e.trk(&e.root, &["show", id]);
    assert_eq!(show()["repository"]["primary_root"], json!(repo));
    fs::create_dir(repo.join(".trk")).unwrap();
    let manifest = repo.join(".trk/config.toml");
    fs::write(&manifest, "schema = 2\n[issues]\nprefix = 'api'\n").unwrap();
    assert_eq!(
        operation(&e, &actor, &key(), &create, 409)["error"]["code"],
        "stale_catalog"
    );
    let next = select(json!({"checkout":repo}));
    let mut overridden = create.clone();
    overridden["create"]["catalog"] = next["catalog"].clone();
    let overridden = operation(&e, &actor, &key(), &overridden, 200);
    crate::assert_id_format(overridden["id"].as_str().unwrap(), Some("api"));
    assert_eq!(show()["id"], id);
    fs::write(
        &manifest,
        "schema = 2\n[issues]\nprefix = 'api'\n[tags]\nspecial = 'Checkout tag'\n",
    )
    .unwrap();
    let tagged = select(json!({"checkout":repo}));
    let mut edit = json!({"edit":{"issue":id,"revision":revision(&e,id),"catalog":tagged["catalog"],"type":"bug","tags":["special"]}});
    operation(&e, &actor, &key(), &edit, 422);
    assert_eq!(show()["type"], "change");
    edit["edit"]["answers"] = json!({"how_to_reproduce":"@literal", "testing_criteria":"works"});
    operation(&e, &actor, &key(), &edit, 200);
    assert_eq!(show()["tags"], json!(["special"]));
    fs::write(&manifest, "invalid = [").unwrap();
    assert_eq!(operation(&e, &actor, &key1, &create, 200), saved);
    create["create"]["title"] = json!("Different");
    assert_eq!(
        operation(&e, &actor, &key1, &create, 409)["error"]["code"],
        "request_id_conflict"
    );
    let detach = json!({"edit":{"issue":id,"revision":revision(&e,id),"checkout":"","catalog":independent["catalog"],"type":"research","answers":{"question":"Why?","scope":"Inspect"},"tags":[]}});
    operation(&e, &actor, &key(), &detach, 200);
    assert!(show()["repository"].is_null());
    assert_eq!(show()["id"], id);
    assert_eq!(show()["type"], "research");
}

#[test]
fn incoming_policy_cycles_and_claimant_guards_survive_preview() {
    let e = setup();
    let (_server, origin) = serve(&e);
    let actor = human(&e, &origin);
    let catalog = post(&e, &actor, "catalog", &json!({}), 200);
    let create = json!({"create":{"title":"Blocked","catalog":catalog["catalog"],"answers":{"question":"Which?","scope":"Both"},"blocked_by":["00001","00002"]}});
    let saved = operation(&e, &actor, &key(), &create, 200);
    let id = saved["id"].as_str().unwrap();
    crate::assert_id_format(id, None);
    let ready = || e.trk(&e.root, &["show", id])["derived"]["ready"] == true;
    let cycle = json!({"dependency":{"issue":"00001","revision":revision(&e,"00001"),"blocker":id,"remove":false}});
    assert_eq!(
        post(&e, &actor, "preview", &cycle, 409)["error"]["code"],
        "cycle"
    );
    assert_eq!(
        operation(&e, &actor, &key(), &cycle, 409)["error"]["code"],
        "cycle"
    );
    let set_any = |rev| json!({"edit":{"issue":id,"revision":rev,"catalog":catalog["catalog"],"blocker_mode":"any"}});
    let stale = set_any(revision(&e, id));
    e.trk(
        &e.root,
        &["close", "00001", "--abandoned", "-m", "No longer planned"],
    );
    assert_eq!(
        operation(&e, &actor, &key(), &stale, 409)["error"]["code"],
        "stale_issue"
    );
    assert!(!ready());
    assert_eq!(
        post(&e, &actor, "preview", &set_any(revision(&e, id)), 200)["ready"],
        false
    );
    e.trk(&e.root, &["close", "00002", "-m", "Done"]);
    let any = set_any(revision(&e, id));
    assert_eq!(post(&e, &actor, "preview", &any, 200)["ready"], true);
    assert!(!ready());
    operation(&e, &actor, &key(), &any, 200);
    assert!(ready());
    e.trk(&e.root, &["claim", id]);
    let release = json!({"release":{"issue":id,"revision":revision(&e,id)}});
    post(&e, &actor, "preview", &release, 403);
    assert_eq!(
        operation(&e, &actor, &key(), &release, 403)["error"]["code"],
        "not_claimant"
    );
    assert_eq!(
        e.trk(&e.root, &["show", id])["claim"]["actor"],
        "human:fixture@example.com"
    );
}

#[test]
fn read_only_pairing_cannot_probe_checkout_or_mutate() {
    let e = setup();
    fs::write(
        e.root.join("tracker/config.toml"),
        "schema = 2\nuse = \"std.compositions.local\"\n[imports]\nstd = \"builtin:standard@1\"\n",
    )
    .unwrap();
    let (_server, origin) = serve(&e);
    let reader = human(&e, &origin);
    let checkout = json!({"checkout":e.root.join("missing")});
    post(&e, &reader, "catalog", &checkout, 403);
    let before = local(&e, "issues/00001");
    let change = json!({"claim":{"issue":"00001","revision":before["revision"]}});
    post(&e, &reader, "preview", &change, 403);
    operation(&e, &reader, &key(), &change, 403);
    assert_eq!(local(&e, "issues/00001"), before);
}
