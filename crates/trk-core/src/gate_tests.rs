use super::*;
use serde_json::json;

fn schema(fields: &[(&str, FactType)]) -> DisplaySchema {
    DisplaySchema {
        fields: fields
            .iter()
            .map(|(key, kind)| DisplayField {
                key: (*key).into(),
                label: (*key).into(),
                kind: *kind,
            })
            .collect(),
        link_hosts: vec!["reports.example.org".into()],
    }
}

fn result(facts: Value) -> Value {
    let mut observation =
        json!({"protocol":"gate-v1","outcome":"satisfied","summary":"report ready"});
    observation["facts"] = facts;
    observation
}

fn parse(schema: &DisplaySchema, value: &Value) -> Result<GateObservation> {
    GateObservation::parse(schema, &serde_json::to_vec(value).unwrap())
}

#[test]
fn unknown_false_zero_and_empty_are_distinct_persisted_values() {
    let schema = schema(&[
        ("unknown", FactType::Integer),
        ("count", FactType::Integer),
        ("ready", FactType::Boolean),
        ("message", FactType::String),
    ]);
    let observation = parse(
        &schema,
        &result(json!({
            "unknown":{"type":"integer","value":null,"unknown_reason":"not queried"},
            "count":{"type":"integer","value":0},
            "ready":{"type":"boolean","value":false},
            "message":{"type":"string","value":""}
        })),
    )
    .unwrap();
    assert!(observation.facts["unknown"].is_unknown());
    assert!(!observation.facts["count"].is_unknown());
    let saved = serde_json::to_value(observation).unwrap();
    assert_eq!(saved["facts"]["unknown"]["value"], Value::Null);
    assert_eq!(saved["facts"]["count"]["value"], 0);
    assert_eq!(saved["facts"]["ready"]["value"], false);
    assert_eq!(saved["facts"]["message"]["value"], "");
}

#[test]
fn wire_rejects_duplicates_at_every_depth_and_extra_output() {
    let schema = schema(&[("ready", FactType::Boolean)]);
    for bytes in [
        r#"{"protocol":"gate-v1","protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true}}}"#,
        r#"{"protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true},"ready":{"type":"boolean","value":false}}}"#,
        r#"{"protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true,"value":false}}}"#,
        r#"{"protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true}},"receipt":{"bindings":{"identity":{"id":1,"id":2}},"evidence":{},"attestations":[]}}"#,
        r#"{"protocol":"gate-v1","outcome":"satisfied","summary":"ok","facts":{"ready":{"type":"boolean","value":true}}} {}"#,
    ] {
        assert!(
            GateObservation::parse(&schema, bytes.as_bytes()).is_err(),
            "accepted {bytes}"
        );
    }
}

#[test]
fn wire_rejects_unknown_missing_and_wrong_types() {
    let schema = schema(&[("count", FactType::Integer)]);
    let valid = result(json!({"count":{"type":"integer","value":0}}));
    let mut cases = Vec::new();
    for key in ["protocol", "outcome", "summary", "facts"] {
        let mut value = valid.clone();
        value.as_object_mut().unwrap().remove(key);
        cases.push(value);
    }
    for (key, value) in [
        ("protocol", json!("gate-v2")),
        ("outcome", json!("passed")),
        ("summary", json!(1)),
        ("last_checked_at", json!("2026-12-07T00:00:00Z")),
        ("primary_link", Value::Null),
        ("receipt", Value::Null),
    ] {
        let mut case = valid.clone();
        case[key] = value;
        cases.push(case);
    }
    for fact in [
        json!({"type":"integer"}),
        json!({"value":0}),
        json!({"type":"integer","value":"0"}),
        json!({"type":"integer","value":0.5}),
        json!({"type":"boolean","value":false}),
        json!({"type":"integer","value":0,"extra":1}),
        json!({"type":"integer","value":0,"unknown_reason":"not unknown"}),
        json!({"type":"integer","value":null,"unknown_reason":null}),
    ] {
        cases.push(result(json!({"count":fact})));
    }
    cases.push(result(json!({})));
    cases.push(result(
        json!({"count":{"type":"integer","value":0},"other":{"type":"integer","value":1}}),
    ));
    for value in cases {
        assert!(parse(&schema, &value).is_err(), "accepted {value}");
    }
}

#[test]
fn text_and_links_are_sanitized_without_changing_handler_outcome() {
    let schema = schema(&[("message", FactType::String), ("report", FactType::Link)]);
    let mut payload = result(json!({
        "message":{"type":"string","value":"safe\u{1b}[31m red\u{1b}[0m\u{202e}!"},
        "report":{"type":"link","value":{"label":"rpt\u{1b}]0;bad title\u{7}-42","url":"javascript:alert(1)"}}
    }));
    payload["summary"] = json!("ready\u{1b}]8;;https://evil.test\u{1b}\\!\u{1b}]8;;\u{1b}\\");
    payload["primary_link"] =
        json!({"label":"Report\u{202e}","url":"https://untrusted.example.org/rpt"});
    let observed = parse(&schema, &payload).unwrap();
    assert_eq!(observed.outcome, GateOutcome::Satisfied);
    assert_eq!(observed.summary, "ready!");
    let saved = serde_json::to_value(observed).unwrap();
    assert_eq!(saved["facts"]["message"]["value"], "safe red!");
    assert_eq!(saved["facts"]["report"]["value"]["label"], "rpt-42");
    assert!(saved["facts"]["report"]["value"]["url"].is_null());
    assert_eq!(saved["primary_link"]["label"], "Report");
    assert!(saved["primary_link"]["url"].is_null());
    assert!(saved["primary_link"]["warning"].is_string());
}

#[test]
fn safe_url_requires_exact_normalized_host_and_https_without_userinfo() {
    let hosts = vec!["reports.example.org".into(), "xn--bcher-kva.example".into()];
    assert_eq!(
        safe_url("HTTPS://REPORTS.EXAMPLE.ORG/a?q=1#detail", &hosts).unwrap(),
        "https://reports.example.org/a?q=1#detail"
    );
    assert!(safe_url("https://bücher.example/report", &hosts).is_ok());
    for url in [
        "http://reports.example.org/a",
        "//reports.example.org/a",
        "https:reports.example.org/a",
        "https://reports.example.org.evil.test/a",
        "https://sub.reports.example.org/a",
        "https://user@reports.example.org/a",
        "https://@reports.example.org/a",
        "https://user:secret@reports.example.org/a",
        "https://reports.example.org/a%0a",
        "https://reports.example.org/%1B]8",
        "https://reports.example.org/%C2%9D",
        "https://reports.example.org/%E2%80%AE",
        "https://reports.example.org/%",
        "https://reports.example.org/%xy",
        "https://reports.example.org/\nnext",
        " https://reports.example.org/",
        "https://reports.example.org\\@evil.test/a",
        "javascript:alert(1)",
        "data:text/plain,hello",
        "file:///tmp/report",
    ] {
        assert!(safe_url(url, &hosts).is_err(), "accepted {url}");
    }
}

#[test]
fn limits_count_utf8_and_encoded_values_and_never_truncate_structured_data() {
    let schema = schema(&[("message", FactType::String)]);
    let valid = result(json!({"message":{"type":"string","value":"x".repeat(1022)}}));
    assert!(parse(&schema, &valid).is_ok()); // JSON quotes count toward 1024.
    for text in ["x".repeat(1023), "é".repeat(512), "\"".repeat(512)] {
        assert!(
            parse(
                &schema,
                &result(json!({"message":{"type":"string","value":text}}))
            )
            .is_err()
        );
    }
    let mut payload = result(json!({"message":{"type":"string","value":"ok"}}));
    payload["summary"] = json!("é".repeat(1025));
    assert!(parse(&schema, &payload).is_err());
    let payload =
        serde_json::to_vec(&result(json!({"message":{"type":"string","value":"ok"}}))).unwrap();
    let limits = GateLimits {
        stdout_bytes: payload.len() - 1,
        stderr_bytes: 0,
    };
    assert!(GateObservation::from_bytes_with_limits(&schema, &payload, limits).is_err());
    assert!(GateObservation::from_bytes(&schema, &vec![b' '; MAX_STDOUT_BYTES + 1]).is_err());
}

#[test]
fn instants_require_valid_rfc3339_and_numbers_remain_finite() {
    let schema = schema(&[("observed", FactType::Instant)]);
    for instant in ["2026-12-07T01:02:03Z", "2026-12-07T01:02:03.123+02:30"] {
        assert!(
            parse(
                &schema,
                &result(json!({"observed":{"type":"instant","value":instant}}))
            )
            .is_ok()
        );
    }
    for instant in [
        "2026-12-07T01:02:03",
        "2026-02-30T01:02:03Z",
        "2026-12-07 01:02:03Z",
        "2026-12-07T01:02:03+0230",
        "2026-12-07T01:02:03Z[UTC]",
    ] {
        assert!(
            parse(
                &schema,
                &result(json!({"observed":{"type":"instant","value":instant}}))
            )
            .is_err()
        );
    }
    let number_schema = super::tests::schema(&[("value", FactType::Number)]);
    let mut observation = parse(
        &number_schema,
        &result(json!({"value":{"type":"number","value":1.5}})),
    )
    .unwrap();
    observation.facts.insert(
        "value".into(),
        GateFact::Number {
            value: Some(f64::INFINITY),
            unknown_reason: None,
        },
    );
    assert!(observation.validate(&number_schema).is_err());
}

#[test]
fn schemas_pin_manifest_order_and_reject_duplicate_or_unsafe_keys() {
    let schema = DisplaySchema::parse(br#"{"fields":[{"key":"z","label":"Last","type":"integer"},{"key":"a","label":"First","type":"boolean"}],"link_hosts":["REPORTS.EXAMPLE.ORG"]}"#).unwrap();
    assert_eq!(schema.fields[0].key, "z");
    assert_eq!(schema.fields[1].key, "a");
    assert_eq!(schema.link_hosts, ["reports.example.org"]);
    let mut duplicate = schema.clone();
    duplicate.fields.push(schema.fields[0].clone());
    assert!(duplicate.validate().is_err());
    let mut controls = schema.clone();
    controls.fields[0].key = "z\u{202e}".into();
    assert!(controls.validate().is_err());
    let mut too_many = schema.clone();
    too_many.fields = (0..21)
        .map(|n| DisplayField {
            key: n.to_string(),
            label: n.to_string(),
            kind: FactType::Integer,
        })
        .collect();
    assert!(too_many.validate().is_err());
}

#[test]
fn malformed_receipts_and_handler_owned_runner_errors_are_rejected() {
    let schema = schema(&[]);
    for receipt in [
        json!({}),
        json!({"bindings":{},"evidence":{},"attestations":[],"extra":true}),
        json!({"bindings":{},"evidence":{"revision":{"type":"integer","value":null}},"attestations":[]}),
        json!({"bindings":{},"evidence":{},"attestations":[{"fake":"authority"}]}),
    ] {
        let mut value = result(json!({}));
        value["receipt"] = receipt;
        assert!(parse(&schema, &value).is_err());
    }
    let mut fake_error = result(json!({}));
    fake_error["error"] = json!({"kind":"execution","code":"timeout","diagnostic":"fake"});
    assert!(parse(&schema, &fake_error).is_err());
}

#[test]
fn diagnostics_redact_strip_and_truncate_on_character_boundaries() {
    let captured = BoundedDiagnostic::capture("token=secret\u{1b}[31m!éé", 20, &["secret"]);
    assert_eq!(captured.original_bytes, "token=secret\u{1b}[31m!éé".len());
    assert!(captured.truncated);
    assert_eq!(captured.text, "token=[REDACTED]!é");
    assert!(!captured.text.contains("secret"));
    let multibyte = BoundedDiagnostic::capture("ééé", 3, &[]);
    assert_eq!(multibyte.text, "é");
    assert!(multibyte.truncated);
    assert_eq!(multibyte.original_bytes, 6);
}

#[test]
fn typed_runner_errors_are_bounded_without_inventing_an_outcome() {
    let error = RunnerError {
        kind: RunnerErrorKind::Execution,
        code: "timeout".into(),
        diagnostic: BoundedDiagnostic {
            text: format!("\u{1b}[31m{}", "é".repeat(MAX_STDERR_BYTES)),
            original_bytes: 100_000,
            truncated: false,
        },
    }
    .validate()
    .unwrap();
    assert_eq!(error.kind, RunnerErrorKind::Execution);
    assert_eq!(error.code, "timeout");
    assert_eq!(error.diagnostic.original_bytes, 100_000);
    assert!(error.diagnostic.truncated);
    assert_eq!(error.diagnostic.text, "é".repeat(MAX_STDERR_BYTES / 2));
    assert!(
        RunnerError::new(RunnerErrorKind::Protocol, "bad\u{202e}", "bad protocol")
            .validate()
            .is_err()
    );
}
