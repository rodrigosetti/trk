use std::collections::BTreeMap;
use std::fs;

use serde_json::{Value, json};
use trk_core::config_v2::Manifest;
use trk_core::config_v2::effective::{EffectiveGate, Resolver};
use trk_core::config_v2::gates::{GateOnPass, GatePurpose, parse_duration, parse_instant};
use trk_core::config_v2::graph::{GraphError, ImportGraph, ResourceKind};

const GATE: &str = r#"
schema = 2
[gates.custom]
description = "Observe a project-defined condition"
purpose = "prerequisite"
permissions = ["clock:read"]
parameters = { delay = { type = "duration", required = false, description = "Delay", min = "1ms", max = "2d" }, when = { type = "instant", required = false, description = "Deadline" } }
constraints = { exactly_one = [["delay", "when"]] }
schedule = { deadline_from = { after = "delay", at = "when" }, first = "deadline", repeat = false }
handler = { kind = "executable", argv = ["./bin/custom"], protocol = "gate-v1" }
display = { fields = [{ key = "ready", label = "Ready", type = "boolean" }], link_hosts = [] }
"#;

#[allow(
    clippy::unwrap_used,
    reason = "Fixture setup failures must fail the test"
)]
fn resolve(source: &str) -> Result<EffectiveGate, GraphError> {
    let dir = tempfile::tempdir().unwrap();
    let graph = ImportGraph::from_text(&dir.path().join("bundle.toml"), source, &())?;
    let reference = graph.resolve(&graph.root, ResourceKind::Gate, "gates.custom", &[])?;
    Resolver::new(&graph).gate(&reference)
}

fn inputs(pairs: &[(&str, Value)]) -> Vec<(String, Value)> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).into(), value.clone()))
        .collect()
}

#[test]
fn rejects_dynamic_lock_names_arbitrary_identities_and_duplicates_at_source() {
    for bad in [
        "['repo']",
        "['repository:other']",
        "['worktree:/tmp/other']",
        "['base:main']",
        "['session:terminal']",
        "['resource:']",
        "['resource:${DB}']",
        "['resource:{{ name }}']",
        "['resource:$(id)']",
        "['resource:db', 'resource:db']",
    ] {
        let error = resolve(&format!("{GATE}locks = {bad}\n"))
            .unwrap_err()
            .to_string();
        assert!(
            error.contains("bundle.toml") && error.contains("locks"),
            "{bad}: {error}"
        );
    }
    let derived = GATE.replace("gates.custom", "gates.parent");
    let derived = resolve(&format!(
        "{derived}locks = []\n[gates.custom]\nextends = 'gates.parent'\n"
    ))
    .unwrap();
    assert!(derived.requirements().needs("global"));
}

#[test]
fn arbitrary_gate_uses_generic_constraints_and_one_checked_deadline() {
    let gate = resolve(GATE).unwrap();
    let at = "2026-12-01T00:00:00Z".parse().unwrap();
    let values = gate
        .validate_inputs(inputs(&[("delay", json!("20m"))]))
        .unwrap();
    assert_eq!(
        gate.deadline(&values, at).unwrap().unwrap().to_string(),
        "2026-12-01T00:20:00Z"
    );
    let values = gate
        .validate_inputs(inputs(&[("when", json!("2026-11-30T21:00:00-02:00"))]))
        .unwrap();
    assert_eq!(values["when"], "2026-11-30T23:00:00Z");
    assert_eq!(
        gate.deadline(&values, at).unwrap().unwrap().to_string(),
        "2026-11-30T23:00:00Z"
    );
    for values in [
        vec![],
        inputs(&[
            ("delay", json!("1m")),
            ("when", json!("2026-12-01T00:00:00Z")),
        ]),
    ] {
        assert!(
            gate.validate_inputs(values)
                .unwrap_err()
                .message
                .contains("exactly one")
        );
    }
    assert!(
        gate.validate_inputs(inputs(&[("delay", json!("3d"))]))
            .is_err()
    );
    assert!(gate.validate_every(Some("5m")).is_err());
    assert!(gate.validate_every(None).unwrap().is_none());
    let mut maximum = BTreeMap::new();
    maximum.insert("delay".into(), json!("1d"));
    let at = jiff::Timestamp::MAX;
    assert!(gate.deadline(&maximum, at).is_err());
}

#[test]
fn inputs_reject_unknown_duplicate_wrong_types_and_invalid_instants() {
    let gate = resolve(GATE).unwrap();
    for values in [
        inputs(&[("unknown", json!("1m"))]),
        inputs(&[("delay", json!("1m")), ("delay", json!("2m"))]),
        inputs(&[("delay", json!(42))]),
        inputs(&[("when", json!("2026-12-01T00:00:00"))]),
        inputs(&[("when", json!("2026-12-01T00:00:00Z[UTC]"))]),
        inputs(&[("when", json!("2026-12-01T00:00:00-00:00"))]),
        inputs(&[("when", json!("2026-12-01T00:00:60Z"))]),
        inputs(&[("when", json!("2026-12-01T00:00:00.0000000001Z"))]),
    ] {
        assert!(gate.validate_inputs(values).is_err());
    }
    for raw in [
        "0s",
        "-1m",
        "1.5h",
        "1month",
        "9223372036854775807w",
        "18446744073709551616ms",
    ] {
        assert!(parse_duration(raw).is_err(), "{raw}");
    }
    assert_eq!(parse_duration("1ms").unwrap().as_millis(), 1);
    assert!(parse_instant("2026-02-30T12:00:00Z").is_err());
}

#[test]
fn typed_defaults_bounds_and_utf8_byte_limits_are_generic() {
    let source = r#"
schema = 2
[gates.custom]
description = "Read one item"
purpose = "prerequisite"
permissions = []
handler = {kind = "executable", argv = ["./observe"], protocol = "gate-v1"}
display = {fields = [], link_hosts = []}
parameters = { count = {type = "integer", required = true, description = "Count", min = 1, max = 3, default = 2}, title = {type = "string", required = false, description = "Title", max_bytes = 3, default = "ok"} }
"#;
    let gate = resolve(source).unwrap();
    let values = gate.validate_inputs([]).unwrap();
    assert_eq!(values["count"], 2);
    assert_eq!(values["title"], "ok");
    for values in [
        inputs(&[("count", json!("2"))]),
        inputs(&[("count", json!(2.0))]),
        inputs(&[("count", json!(4))]),
        inputs(&[("title", json!("éé"))]),
        inputs(&[("title", Value::Null)]),
    ] {
        assert!(gate.validate_inputs(values).is_err());
    }
    assert!(resolve(&source.replace("default = 2", "default = 4")).is_err());
    assert!(resolve(&source.replace("min = 1, max = 3", "min = 4, max = 3")).is_err());
    assert!(
        Manifest::parse(
            std::path::Path::new("config.toml"),
            &source.replace("default = 2", "default = '2'")
        )
        .is_err()
    );
    let required = source.replace(", default = 2", "");
    assert!(
        resolve(&required)
            .unwrap()
            .validate_inputs([])
            .unwrap_err()
            .message
            .contains("missing required")
    );
}

#[test]
fn schema_rejects_impossible_constraints_unsafe_handlers_and_bad_display() {
    for source in [
        GATE.replace("[[\"delay\", \"when\"]]", "[[\"delay\", \"missing\"]]"),
        GATE.replace("[[\"delay\", \"when\"]]", "[[\"delay\", \"delay\"]]"),
        GATE.replace(
            "required = false, description = \"Delay\"",
            "required = true, description = \"Delay\"",
        ),
        GATE.replace("type = \"instant\"", "type = \"string\", max_bytes = 50"),
        GATE.replace("deadline_from = { after = \"delay\", at = \"when\" }, ", ""),
        GATE.replace("./bin/custom", "custom"),
        GATE.replace("./bin/custom", "../custom"),
        GATE.replace(
            "protocol = \"gate-v1\"",
            "protocol = \"gate-v1\", context = {wait_id = 'forged'}",
        ),
        GATE.replace("link_hosts = []", "link_hosts = ['https://example.org']"),
        GATE.replace(
            "protocol = \"gate-v1\"",
            "protocol = \"gate-v1\", context = {completion_policy = 'pr_level'}",
        ),
        GATE.replace(
            "protocol = \"gate-v1\"",
            "protocol = \"gate-v1\", context = {display_fields = {state = 'string'}}",
        ),
        GATE.replace(
            "link_hosts = []",
            "link_hosts = ['example.org', 'EXAMPLE.org']",
        ),
        GATE.replace("purpose = \"prerequisite\"", "purpose = \"completion\""),
    ] {
        assert!(resolve(&source).is_err(), "{source}");
    }
    assert!(
        Manifest::parse(
            std::path::Path::new("config.toml"),
            &GATE.replace("gate-v1", "gate-v2")
        )
        .is_err()
    );
    assert!(
        GatePurpose::Prerequisite
            .validate_on_pass(GateOnPass::Close)
            .is_err()
    );
    assert_eq!(
        GatePurpose::Prerequisite.default_on_pass(),
        GateOnPass::Wake
    );
    assert_eq!(GatePurpose::Completion.default_on_pass(), GateOnPass::Close);
}

#[test]
fn defaults_participate_in_exactly_one_constraints() {
    let source = GATE.replace(
        "description = \"Delay\",",
        "description = \"Delay\", default = \"1m\",",
    );
    let gate = resolve(&source).unwrap();
    assert_eq!(gate.validate_inputs([]).unwrap()["delay"], "1m");
    assert!(
        gate.validate_inputs(inputs(&[("when", json!("2026-12-01T00:00:00Z"))]))
            .is_err()
    );
    assert!(
        resolve(&source.replace(
            "description = \"Deadline\"",
            "description = \"Deadline\", default = \"2026-12-01T00:00:00Z\""
        ))
        .is_err()
    );
}

#[test]
fn scripts_are_immutable_digest_bound_submissions_not_paths() {
    let source = r#"
schema = 2
[gates.custom]
description = "Observe a submitted script"
purpose = "prerequisite"
permissions = ["script:observe"]
handler = {kind = "executable", argv = ["./observe"], protocol = "gate-v1"}
display = {fields = [], link_hosts = []}
parameters = { script = {type = "script", required = true, description = "Immutable script", max_bytes = 16} }
"#;
    let gate = resolve(source).unwrap();
    let script = json!({"content": "abc", "sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"});
    assert_eq!(
        gate.validate_inputs(inputs(&[("script", script.clone())]))
            .unwrap()["script"],
        script
    );
    for (content, sha256) in [
        (
            "",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        ),
        (
            "286",
            "00328ce57bbc14b33bd6695bc8eb32cdf2fb5f3a7d89ec14a42825e15d39df60",
        ),
    ] {
        let script = json!({"content": content, "sha256": sha256});
        assert_eq!(
            gate.validate_inputs(inputs(&[("script", script.clone())]))
                .unwrap()["script"],
            script
        );
    }
    for script in [
        json!("/tmp/script"),
        json!({"content": "changed", "sha256": "bad"}),
        json!({"content": "abc", "sha256": "bad", "path": "/tmp/script"}),
        json!({"content": "abc", "sha256": script["sha256"].as_str().unwrap().to_uppercase()}),
        json!({"content": "abc", "sha256": &script["sha256"].as_str().unwrap()[1..]}),
        json!({"content": "abc", "sha256": format!("{}0", script["sha256"].as_str().unwrap())}),
        json!({"content": "changed", "sha256": script["sha256"]}),
    ] {
        assert!(gate.validate_inputs(inputs(&[("script", script)])).is_err());
    }
}

#[test]
fn gate_exports_inheritance_and_references_keep_defining_origins() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("base.toml"),
        format!("{GATE}\n[exports.gates]\npublic = 'gates.custom'\n"),
    )
    .unwrap();
    fs::write(dir.path().join("facade.toml"), "schema = 2\n[imports]\nbase = 'base.toml'\n[exports.gates]\nforwarded = 'base.gates.public'\n").unwrap();
    let source = r#"
schema = 2
[imports]
lib = "facade.toml"
[exports.gates]
inherited = "gates.custom"
[gates.custom]
extends = "lib.gates.forwarded"
permissions = []
[workflows.base]
gates = ["gates.custom"]
[workflows.inherited]
extends = "workflows.base"
[workflows.cleared]
extends = "workflows.base"
gates = []
[landings.base]
gate = "gates.custom"
[landings.child]
extends = "landings.base"
"#;
    let graph = ImportGraph::from_text(&dir.path().join("root.toml"), source, &()).unwrap();
    let resolver = Resolver::new(&graph);
    let reference = graph
        .resolve(&graph.root, ResourceKind::Gate, "gates.custom", &[])
        .unwrap();
    let gate = resolver.gate(&reference).unwrap();
    let exports = graph
        .inspect_exports()
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let inherited = exports
        .iter()
        .find(|export| export.name == "inherited")
        .unwrap();
    assert_eq!(inherited.reference.origin.bundle, graph.root);
    assert_eq!(
        inherited.reference.origin.field,
        ["exports", "gates", "inherited"]
    );
    assert_eq!(inherited.lineage.len(), 2);
    assert_eq!(inherited.lineage[0].identity, gate.lineage[0].identity);
    assert_eq!(inherited.lineage[0].exports, gate.lineage[0].exports);
    assert_eq!(
        inherited.lineage[0].import_chain,
        gate.lineage[0].import_chain
    );
    assert_eq!(gate.lineage.len(), 2);
    assert_eq!(gate.lineage[0].exports.len(), 2);
    assert!(
        gate.parameters.as_ref().unwrap().origins[0]
            .field
            .join(".")
            .ends_with("gates.custom.parameters")
    );
    assert_ne!(
        gate.parameters.as_ref().unwrap().origins[0].bundle,
        graph.root
    );
    assert_eq!(
        gate.permissions.as_ref().unwrap().value,
        [] as [std::string::String; 0]
    );
    assert_eq!(gate.permissions.as_ref().unwrap().origins.len(), 2);
    for (name, count) in [("inherited", 1), ("cleared", 0)] {
        let reference = graph
            .resolve(
                &graph.root,
                ResourceKind::Workflow,
                &format!("workflows.{name}"),
                &[],
            )
            .unwrap();
        let workflow = resolver.workflow(&reference).unwrap();
        assert_eq!(workflow.gates.unwrap().value.len(), count);
    }
    let reference = graph
        .resolve(&graph.root, ResourceKind::Landing, "landings.child", &[])
        .unwrap();
    assert_eq!(
        resolver
            .landing(&reference)
            .unwrap()
            .gate
            .unwrap()
            .value
            .identity
            .name,
        "custom"
    );
    assert!(
        graph
            .resolve(&graph.root, ResourceKind::Gate, "lib.gates.public", &[])
            .is_err()
    );
    assert!(
        Manifest::parse(
            std::path::Path::new("config.toml"),
            "schema = 2\n[gates.custom]\nextends = 'workflows.base'"
        )
        .is_err()
    );
}

#[test]
fn inherited_invalid_field_errors_point_to_the_defining_manifest() {
    let dir = tempfile::tempdir().unwrap();
    let base = GATE
        .replace("[gates.custom]", "[gates.base]")
        .replace("./bin/custom", "custom");
    fs::write(
        dir.path().join("base.toml"),
        format!("{base}\n[exports.gates]\nbase = 'gates.base'\n"),
    )
    .unwrap();
    let source =
        "schema = 2\n[imports]\nlib = 'base.toml'\n[gates.custom]\nextends = 'lib.gates.base'\n";
    let graph = ImportGraph::from_text(&dir.path().join("root.toml"), source, &()).unwrap();
    let reference = graph
        .resolve(&graph.root, ResourceKind::Gate, "gates.custom", &[])
        .unwrap();
    let error = Resolver::new(&graph).gate(&reference).unwrap_err();
    let origin = error.origin.unwrap();
    assert_ne!(origin.bundle, graph.root);
    assert_eq!(origin.field, ["gates", "base", "handler"]);
}

#[test]
fn completion_receipts_bind_runner_identity_destination_and_declared_capabilities() {
    let receipt = "receipt = {bindings = ['wait_id', 'revision', 'repository', 'base', 'head'], evidence = {oid = 'string'}, attestations = ['clock:read']}\n";
    let source = GATE.replace("purpose = \"prerequisite\"", "purpose = \"completion\"");
    let source = format!("{source}\n{receipt}");
    let gate = resolve(&source).unwrap();
    assert_eq!(
        gate.purpose.unwrap().value.default_on_pass(),
        GateOnPass::Close
    );
    for source in [
        source.replace(", 'repository'", ""),
        source.replace(", 'base'", ""),
        source.replace(", 'head'", ""),
        source.replace("'head'", "'handler_chosen_identity'"),
        source.replace(
            "attestations = ['clock:read']",
            "attestations = ['undeclared:grant']",
        ),
        source.replace("evidence = {oid = 'string'}", "evidence = {}"),
    ] {
        assert!(resolve(&source).is_err(), "{source}");
    }
}

#[test]
fn omitted_string_limits_are_bounded_and_visible_in_effective_schema() {
    let source = r#"
schema = 2
[gates.custom]
description = "Read a bounded string"
purpose = "prerequisite"
permissions = []
handler = {kind = "executable", argv = ["./observe"], protocol = "gate-v1"}
display = {fields = [], link_hosts = []}
parameters = {text = {type = "string", required = true, description = "Text"}}
"#;
    let gate = resolve(source).unwrap();
    let schema = serde_json::to_value(&gate.parameters.as_ref().unwrap().value).unwrap();
    let limit = trk_core::config_v2::gates::DEFAULT_MAX_STRING_BYTES;
    assert_eq!(schema["text"]["max_bytes"], limit);
    assert!(
        gate.validate_inputs(inputs(&[("text", json!("x".repeat(limit + 1)))]))
            .is_err()
    );
}

#[test]
fn schemas_replace_whole_and_gate_inheritance_cycles_are_reported() {
    let source = GATE.replace("[gates.custom]", "[gates.base]");
    let source = format!(
        "{source}\n[gates.custom]\nextends = 'gates.base'\nparameters = {{}}\nconstraints = {{exactly_one = []}}\nschedule = {{}}\n"
    );
    let gate = resolve(&source).unwrap();
    assert!(gate.parameters.as_ref().unwrap().value.is_empty());
    assert!(
        gate.validate_inputs(inputs(&[("delay", json!("1m"))]))
            .is_err()
    );
    assert!(gate.validate_inputs([]).unwrap().is_empty());
    let cycle = "schema = 2\n[gates.custom]\nextends = 'gates.other'\n[gates.other]\nextends = 'gates.custom'\n";
    assert!(
        resolve(cycle)
            .unwrap_err()
            .message
            .contains("inheritance cycle")
    );
}

#[test]
fn instants_reject_offsets_outside_rfc3339_ranges() {
    for raw in ["2026-12-01T00:00:00+24:00", "2026-12-01T00:00:00+01:60"] {
        assert!(parse_instant(raw).is_err(), "{raw}");
    }
}

#[test]
fn resolver_requires_a_completion_gate_and_a_fixed_read_only_invocation() {
    let source = GATE.replace("prerequisite", "completion").replace(
        "protocol = \"gate-v1\"",
        "protocol = \"gate-v1\", resolver = {args = ['--resolve'], capability = 'clock:read'}",
    );
    let source = format!(
        "{source}\nreceipt = {{bindings = ['wait_id', 'revision', 'repository', 'base', 'head'], evidence = {{observed = 'string'}}, attestations = ['clock:read']}}\n"
    );
    let gate = resolve(&source).unwrap();
    let handler = serde_json::to_value(gate.handler.unwrap().value).unwrap();
    assert_eq!(handler["resolver"]["args"], json!(["--resolve"]));
    for invalid in [
        source.replace("purpose = \"completion\"", "purpose = \"prerequisite\""),
        source.replace("'--resolve'", ""),
        source.replace("'--resolve'", "' '"),
        source.replace("'--resolve'", "'{{ input }}'"),
        source.replace("'--resolve'", "\"bad\\u0000arg\""),
        source.replace("clock:read", "clock:write"),
        source.replace("capability = 'clock:read'", "capability = 'other:read'"),
    ] {
        let error = resolve(&invalid).unwrap_err().to_string();
        assert!(error.contains("resolver"), "{invalid}: {error}");
    }
    for name in [
        "target",
        "source_repository",
        "destination_repository",
        "work_binding",
    ] {
        let invalid = source.replace(
            "resolver =",
            &format!("context = {{ {name} = 'forged' }}, resolver ="),
        );
        assert!(resolve(&invalid).unwrap_err().message.contains(name));
    }
}

#[test]
fn script_definitions_cannot_request_mutation_or_completion_authority() {
    let source = r#"
schema = 2
[gates.custom]
description = "Observe a submitted script"
purpose = "prerequisite"
permissions = ["script:observe"]
handler = {kind = "executable", argv = ["./observe"], protocol = "gate-v1"}
display = {fields = [], link_hosts = []}
parameters = { code = {type = "script", required = true, description = "Immutable script"} }
"#;
    for invalid in [
        source.replace("[\"script:observe\"]", "[]"),
        source.replace("[\"script:observe\"]", "[\"script:observe\", \"repo:write\"]"),
        source.replace("purpose = \"prerequisite\"", "purpose = \"completion\""),
        source.replace("required = true", "required = false"),
        source.replace(
            "parameters = { code =",
            "parameters = { another = {type = \"script\", required = true, description = \"Second script\"}, code =",
        ),
    ] {
        assert!(resolve(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn completion_policy_is_an_optional_opaque_name() {
    assert!(resolve(GATE).unwrap().completion_policy.is_none());
    for name in ["pr_level", "strict_ancestry", "verified-build", "ExactID"] {
        let source = format!("{GATE}\ncompletion_policy = '{name}'\n");
        let gate = resolve(&source).unwrap();
        assert_eq!(gate.completion_policy.unwrap().value.as_str(), name);
    }
    for value in [
        "'not.a.name'",
        "'123'",
        "''",
        "' pr_level '",
        "true",
        "42",
        "['pr_level']",
        "{ policy = 'pr_level' }",
    ] {
        let source = format!("{GATE}\ncompletion_policy = {value}\n");
        let error = Manifest::parse(std::path::Path::new("config.toml"), &source).unwrap_err();
        assert_eq!(error.line, source.lines().count(), "{value}: {error}");
    }
}
