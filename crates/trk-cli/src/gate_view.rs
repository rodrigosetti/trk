//! Presentation of durable gate evidence only; never resolves or queries a gate.
use serde_json::Value;
use trk_core::gate::sanitize_text;

fn text(value: &Value) -> String {
    value
        .as_str()
        .map_or_else(|| value.to_string(), str::to_owned)
}

fn link(value: &Value) -> String {
    let label = value["label"].as_str().unwrap_or("link");
    match value["url"].as_str() {
        Some(url) => format!("{label} — {url}"),
        None => format!(
            "{label} — {}",
            value["warning"].as_str().unwrap_or("URL unavailable")
        ),
    }
}

pub(crate) fn summary(result: &Value) -> String {
    let evidence = &result["evidence"];
    let observation = &evidence["observation"];
    sanitize_text(&if evidence["kind"] == "runner_error" {
        format!(
            "runner error {}: {}",
            evidence["error"]["code"].as_str().unwrap_or("unknown"),
            evidence["error"]["diagnostic"]["text"]
                .as_str()
                .unwrap_or("execution failed")
        )
    } else {
        format!(
            "{}: {}",
            observation["outcome"].as_str().unwrap_or("unknown"),
            observation["summary"].as_str().unwrap_or("")
        )
    })
}

pub(crate) fn record_summary(result: &trk_core::waits::GateResultRecord) -> String {
    use trk_core::waits::GateEvidence;
    sanitize_text(&match &result.evidence {
        GateEvidence::Observation { observation } => format!(
            "{}: {}",
            match observation.outcome {
                trk_core::gate::GateOutcome::Pending => "pending",
                trk_core::gate::GateOutcome::Satisfied => "satisfied",
                trk_core::gate::GateOutcome::NeedsAttention => "needs_attention",
            },
            observation.summary
        ),
        GateEvidence::RunnerError { error } => {
            format!("runner error {}: {}", error.code, error.diagnostic.text)
        }
    })
}

pub(crate) fn fields(result: &Value) -> Vec<(String, String)> {
    let mut fields = Vec::new();
    let mut push =
        |label: &str, value: String| fields.push((sanitize_text(label), sanitize_text(&value)));
    let accepted = &result["accepted"];
    push("gate", text(&accepted["gate"]));
    push("pending work", text(&accepted["pending_work"]));
    push("last check", text(&result["last_checked_at"]));
    let evidence = &result["evidence"];
    if evidence["kind"] == "runner_error" {
        push("runner error", summary(result));
    } else if let Some(observation) = evidence.get("observation") {
        push("outcome", text(&observation["outcome"]));
        push("summary", text(&observation["summary"]));
        if let Some(primary) = observation.get("primary_link") {
            push("link", link(primary));
        }
        for field in accepted["display"]["fields"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let key = field["key"].as_str().unwrap_or("");
            let fact = &observation["facts"][key];
            let value = &fact["value"];
            let shown = if value.is_null() {
                fact["unknown_reason"]
                    .as_str()
                    .map_or_else(|| "unknown".into(), |reason| format!("unknown: {reason}"))
            } else if fact["type"] == "link" {
                link(value)
            } else {
                text(value)
            };
            push(field["label"].as_str().unwrap_or(key), shown);
        }
    }
    if let Some(disposition) = result.get("disposition") {
        push(
            "disposition",
            format!(
                "{} — {}",
                text(&disposition["disposition"]),
                disposition["detail"].as_str().unwrap_or("")
            ),
        );
    }
    if let Some(wake) = result.get("wake") {
        push(
            "delivery",
            format!(
                "{} — {}",
                text(&wake["status"]),
                wake["detail"].as_str().unwrap_or("")
            ),
        );
    }
    fields
}
