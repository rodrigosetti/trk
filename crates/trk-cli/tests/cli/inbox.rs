//! Managed production-path acceptance, plus deliberately unqualified host refusals.
use super::rex_launch::Rex;
use super::*;
use trk_core::inbox::{HostBinding, HostCapabilities, HostQualification};

struct Inbox {
    rex: Rex,
    issue: String,
    run: String,
    actor: String,
    instance: String,
}

impl Inbox {
    fn new() -> Self {
        let rex = Rex::new(false, false, false);
        let issue = rex.launch_claim(false, "registered");
        let history = rex.history(&issue);
        let run = history["runs"][0]["id"].as_str().unwrap().to_owned();
        let actor = history["runs"][0]["actor"].as_str().unwrap().to_owned();
        let instance = uuid::Uuid::new_v4().to_string();
        let process = trk_core::system::process_identity(i64::from(std::process::id())).unwrap();
        let capabilities = HostCapabilities {
            admission_consumption: true,
            provenance: true,
            pending_revocation: true,
            cancellation_settlement: true,
            restore: true,
            provider_admission: true,
            tools: true,
            mutation_fencing: true,
        };
        let mut store = rex.store();
        store.opts.host_process = Some(process.clone());
        store.opts.host_instance = Some(instance.clone());
        // Intentionally overclaim component capability: the production broker
        // must refuse this record rather than trust stored self-attestation.
        store.opts.host_qualification = Some(HostQualification {
            adapter: "unqualified-fixture".into(),
            version: "1.5.2".into(),
            capabilities: capabilities.clone(),
        });
        store
            .write(&actor, false, |c| {
                c.inbox_stage(&run, "trk-send", &actor, "Unqualified pending instruction")?;
                assert!(c.bind_run_session(&run)?);
                c.host_register(&HostBinding {
                    run_id: run.clone(),
                    instance_id: instance.clone(),
                    adapter: "unqualified-fixture".into(),
                    version: "1.5.2".into(),
                    conversation: uuid::Uuid::new_v4().to_string(),
                    host: local_host(),
                    pid: process.pid,
                    birth: process.birth.clone(),
                    cwd: rex
                        .project
                        .canonicalize()
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                    capabilities,
                })?;
                c.rex_started(&run)?;
                Ok(())
            })
            .unwrap();
        Self {
            rex,
            issue,
            run,
            actor,
            instance,
        }
    }

    fn rpc(&self, request: Value) -> Value {
        let mut child = self
            .rex
            .cmd()
            .env("TRK_RUN_ID", &self.run)
            .env("TRK_ACTOR", &self.actor)
            .args(["--json", "__inbox"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| panic!("{error}: {output:?}"))
    }

    fn wait(&self, condition: Option<&str>, pass_wake: bool) {
        let mut store = self.rex.store();
        let binding = store
            .read(None, |c| c.host_binding(&self.run))
            .unwrap()
            .unwrap();
        store.opts.host_qualification = Some(HostQualification {
            adapter: binding.adapter,
            version: binding.version,
            capabilities: binding.capabilities,
        });
        store.opts.host_process = trk_core::system::process_identity(i64::from(std::process::id()));
        store.opts.host_instance = Some(self.instance.clone());
        store
            .write(&self.actor, false, |c| {
                c.wait(
                    &self.issue,
                    trk_core::ops::WaitOpts {
                        reason: Some("Publish the pending release".into()),
                        check: condition.map(str::to_owned),
                        on_pass: if pass_wake {
                            trk_core::model::OnPass::Wake
                        } else {
                            trk_core::model::OnPass::Close
                        },
                        ..Default::default()
                    },
                )
            })
            .unwrap();
    }

    fn ledger(&self) -> Value {
        self.rex.ok(&["inbox", &self.issue])
    }
    fn history(&self) -> Value {
        self.rex.history(&self.issue)
    }
}

#[test]
fn inbox_production_broker_refuses_unqualified_live_host_without_consumption_or_effects() {
    let host = Inbox::new();
    let before = host.history();
    let ledger = host.ledger();
    assert_eq!(ledger["run_id"], host.run);
    let message = &ledger["messages"][0];
    assert_eq!(message["state"], "queued");
    assert_eq!(message["source"], "trk-send");
    assert_eq!(message["actor"], host.actor);
    let grant = &message["grant"];
    assert!(grant.is_object());
    for request in [
        json!({"op":"next", "run_id":host.run, "instance_id":host.instance}),
        json!({"op":"ack", "grant":grant}),
        json!({"op":"authorize", "grant":grant}),
        json!({"op":"effect", "grant":grant, "action":{"action":"note", "text":"forbidden effect"}}),
        json!({"op":"complete", "grant":grant}),
    ] {
        assert_eq!(host.rpc(request)["error"]["code"], "not_permitted");
        assert_eq!(host.history(), before);
        assert_eq!(host.ledger(), ledger);
    }
}

#[test]
fn inbox_production_send_and_resume_refuse_without_restoration_or_enqueue() {
    for waiting in [false, true] {
        let host = Inbox::new();
        if waiting {
            host.wait(None, false);
        }
        let before = host.history();
        let ledger = host.ledger();
        let args = if waiting {
            vec!["--json", "resume", &host.issue, "--message", "Use SQLite"]
        } else {
            vec!["--json", "send", &host.issue, "Not human chat authority"]
        };
        let output = host.rex.cmd().args(args).output().unwrap();
        assert!(!output.status.success(), "{output:?}");
        assert_eq!(host.history(), before);
        assert_eq!(host.ledger(), ledger);
    }
}

#[test]
fn inbox_unqualified_wakes_reopen_with_pending_reason_and_direct_close_still_closes() {
    for mode in ["failure", "pass", "timeout", "direct-close"] {
        let host = Inbox::new();
        if mode == "timeout" {
            let path = host.rex.project.join(".trk/config.toml");
            let mut config: toml::Value =
                toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            config
                .as_table_mut()
                .unwrap()
                .entry("queue")
                .or_insert_with(|| toml::Value::Table(Default::default()))
                .as_table_mut()
                .unwrap()
                .insert("timeout".into(), "1s".into());
            std::fs::write(path, toml::to_string(&config).unwrap()).unwrap();
        }
        host.wait(
            Some(match mode {
                "pass" | "direct-close" => "exit 0",
                "timeout" => "printf 'condition stalled'; exec sleep 10",
                _ => "printf 'repair this failure'; exit 1",
            }),
            mode == "pass",
        );
        let result = host.rex.ok(&["queue", "run", &host.issue])["results"][0].clone();
        assert_eq!(
            result["result"],
            match mode {
                "pass" => "pass_reopened",
                "direct-close" => "passed",
                _ => "failed",
            },
            "{result:#}"
        );
        let history = host.history();
        assert_eq!(
            history["state"],
            if mode == "direct-close" {
                "closed"
            } else {
                "open"
            }
        );
        assert!(history["claim"].is_null());
        if mode == "pass" {
            assert!(
                history["notes"]
                    .to_string()
                    .contains("Publish the pending release")
            );
        }
        if mode == "timeout" {
            assert_eq!(result["timed_out"], true);
        }
        assert!(
            host.ledger()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(
                    |message| message["state"] != "acknowledged" && message["state"] != "completed"
                )
        );
    }
}

#[test]
fn inbox_production_briefing_send_and_owned_tools_have_distinct_durable_receipts() {
    let host = super::managed_fixture::Managed::new(false, false, true, false);
    let first = host.request(1);
    let acknowledged = host.ledger()["messages"][0].clone();
    assert_eq!(acknowledged["source"], "briefing");
    assert_eq!(acknowledged["state"], "acknowledged");
    assert!(acknowledged["acknowledged_at"].is_string());
    assert!(acknowledged["settled_at"].is_null());
    assert!(first["messages"].to_string().contains("Same title"));
    host.respond(1, json!({"tool":"trk_write","arguments":{"path":"accepted.txt","text":"owned production write"}}));
    let continuation = host.request(2);
    assert!(continuation["messages"].to_string().contains("call_1"));
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&host.binding().cwd).join("accepted.txt"))
            .unwrap(),
        "owned production write"
    );
    host.respond(
        2,
        json!({"tool":"trk_note","arguments":{"text":"native production tracker note"}}),
    );
    host.request(3);
    host.respond(3, json!({"text":"Both fenced effects committed."}));
    let completed = host.completed(0);
    assert_eq!(completed["grant"], acknowledged["grant"]);
    assert!(completed["settled_at"].is_string());
    assert!(
        host.history()["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note["actor"] == host.actor
                && note["body"] == "native production tracker note")
    );

    // Suspend only the real host while admitting input, so enqueue and ACK
    // cannot be conflated even on fast machines.
    host.signal("-STOP");
    let sent = host.send("Second durable human instruction");
    let queued = host.ledger()["messages"][1].clone();
    assert_eq!(queued["state"], "queued", "{sent:#}");
    assert_eq!(queued["source"], "trk-send");
    assert!(queued["actor"].as_str().unwrap().starts_with("human:"));
    assert!(queued["acknowledged_at"].is_null());
    host.signal("-CONT");
    let second = host.request(4);
    assert!(
        second["messages"]
            .to_string()
            .contains("Second durable human instruction")
    );
    assert_eq!(host.ledger()["messages"][1]["state"], "acknowledged");
    host.respond(4, json!({"text":"Second instruction completed."}));
    assert_eq!(host.completed(1)["grant"], queued["grant"]);
    let sender = format!("agent:fixture:{}", uuid::Uuid::new_v4());
    let output = host
        .rex
        .cmd()
        .env("TRK_ACTOR", &sender)
        .args([
            "--json",
            "send",
            &host.issue,
            "Agent-authored durable instruction",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    host.request(5);
    assert_eq!(host.ledger()["messages"][2]["actor"], sender);
    assert_eq!(host.ledger()["messages"][2]["source"], "trk-send");
    host.respond(5, json!({"text":"Agent provenance preserved."}));
    host.completed(2);

    let state = host.rex.state();
    assert_eq!(state["windows"].as_array().unwrap().len(), 1);
    for request in state["requests"].as_array().unwrap() {
        assert_ne!(request["method"], "block.send_text");
        assert_ne!(request["method"], "terminal.send");
    }
    let command = &state["windows"][0]["payload"]["layout"]["block"]["options"]["command"];
    assert!(command.to_string().contains("--broker"));
    assert!(
        !command
            .to_string()
            .contains("Second durable human instruction")
    );
    assert!(
        !command
            .to_string()
            .contains(acknowledged["text"].as_str().unwrap())
    );
}

#[test]
fn inbox_production_expiry_before_consumption_never_acks_or_dispatches() {
    let host = super::managed_fixture::Managed::new(true, false, false, false);
    host.finish_briefing();
    let binding = host.binding();
    host.signal("-STOP");
    host.send("This queued instruction must expire before consumption");
    assert_eq!(host.ledger()["messages"][1]["state"], "queued");
    host.expire();
    host.signal("-CONT");
    host.until("expired host exit", || {
        trk_core::system::process_identity(binding.pid).is_none()
    });
    let message = host.ledger()["messages"][1].clone();
    assert_eq!(message["state"], "revoked");
    assert!(message["acknowledged_at"].is_null());
    assert!(host.file("request-2.json").is_none());
    assert!(host.history()["claim"].is_null());
}

#[test]
fn inbox_production_late_remote_tool_cannot_mutate_or_drain_revoked_work() {
    use trk_core::inbox::{ExecutionGrant, InboxEffect};
    let host = super::managed_fixture::Managed::new(false, false, true, false);
    host.request(1);
    let binding = host.binding();
    let grant: ExecutionGrant =
        serde_json::from_value(host.ledger()["messages"][0]["grant"].clone()).unwrap();
    host.signal("-STOP");
    host.send("Queued work must not be drained after revocation");
    host.respond(1, json!({"tool":"trk_write","arguments":{"path":"late.txt","text":"forbidden late mutation"}}));
    host.until("remote response completion", || {
        host.file("finished-1.json").is_some()
    });
    host.revoke();
    assert!(
        trk_core::system::process_identity(binding.pid).is_some(),
        "old handler must still be live"
    );
    // This is a real owner test using production-issued identity, not merely
    // an assertion that the SDK discarded provider output.
    let error = host
        .owner_effect(
            &binding,
            &grant,
            &InboxEffect::Write {
                path: "late.txt".into(),
                text: "forbidden delayed handler write".into(),
            },
        )
        .unwrap_err();
    assert_eq!(error.code(), trk_core::error::Code::NotPermitted, "{error}");
    assert!(
        host.owner_effect(
            &binding,
            &grant,
            &InboxEffect::Note {
                text: "forbidden delayed tracker note".into(),
            }
        )
        .is_err()
    );
    host.signal("-CONT");
    host.until("revoked host exit", || {
        trk_core::system::process_identity(binding.pid).is_none()
    });
    assert!(!std::path::Path::new(&binding.cwd).join("late.txt").exists());
    assert!(
        !host.history()["notes"]
            .to_string()
            .contains("forbidden delayed tracker note")
    );
    assert_eq!(host.ledger()["messages"][0]["state"], "uncertain");
    assert_eq!(host.ledger()["messages"][1]["state"], "revoked");
    assert!(
        host.file("request-2.json").is_none(),
        "no continuation, retry or queued drain"
    );
}

#[test]
fn inbox_production_restore_uses_new_instance_and_history_only_as_context() {
    use trk_core::inbox::{ExecutionGrant, InboxEffect};
    let host = super::managed_fixture::Managed::new(true, false, true, false);
    host.finish_briefing();
    let original = host.binding();
    let old: ExecutionGrant =
        serde_json::from_value(host.ledger()["messages"][0]["grant"].clone()).unwrap();
    host.signal("-USR1");
    host.until("replacement managed host", || {
        host.binding().instance_id != original.instance_id
    });
    let replacement = host.binding();
    assert_ne!(replacement.pid, original.pid);
    assert_eq!(replacement.conversation, original.conversation);
    assert_eq!(host.ledger()["messages"][0]["state"], "completed");
    assert!(
        host.file("request-2.json").is_none(),
        "restore must not replay history"
    );
    host.send("Fresh authority after explicit restore");
    let request = host.request(2);
    let fresh = host.ledger()["messages"][1].clone();
    assert_eq!(fresh["grant"]["instance_id"], replacement.instance_id);
    assert_ne!(fresh["grant"]["message_id"], old.message_id);
    assert!(
        request["messages"]
            .to_string()
            .contains("Initial briefing understood.")
    );
    assert!(
        request["messages"]
            .to_string()
            .contains("Fresh authority after explicit restore")
    );
    assert!(
        host.owner_effect(
            &original,
            &old,
            &InboxEffect::Note {
                text: "old instance must not adopt replacement authority".into(),
            }
        )
        .is_err()
    );
    host.respond(2, json!({"tool":"trk_write","arguments":{"path":"restored.txt","text":"fresh instance write"}}));
    host.request(3);
    host.respond(3, json!({"text":"Restored instance completed fresh work."}));
    host.completed(1);
    assert_eq!(
        std::fs::read_to_string(std::path::Path::new(&replacement.cwd).join("restored.txt"))
            .unwrap(),
        "fresh instance write"
    );
}

#[test]
fn inbox_production_human_resume_preserves_actor_and_renews_lease_without_wake_budget() {
    let host = super::managed_fixture::Managed::new(false, false, false, false);
    host.request(1);
    host.configure(|config| {
        config["queue"]["max_wakes"] = 0.into();
        config["claims"]["agent_lease"] = "1h".into();
    });
    let before = host.history()["claim"].clone();
    host.respond(
        1,
        json!({"tool":"trk_wait","arguments":{"reason":"Human decision required"}}),
    );
    host.until("fenced model wait", || host.history()["state"] == "waiting");
    assert!(host.history()["claim"].is_null());
    let resumed = host.rex.ok(&[
        "resume",
        &host.issue,
        "--message",
        "Continue with approved option B",
    ]);
    let request = host.request(2);
    assert!(
        request["messages"]
            .to_string()
            .contains("Continue with approved option B")
    );
    let claim = host.history()["claim"].clone();
    assert_eq!(claim["actor"], before["actor"], "{resumed:#}");
    assert_eq!(claim["run_id"], before["run_id"]);
    assert!(
        claim["authority_generation"].as_i64().unwrap()
            > before["authority_generation"].as_i64().unwrap()
    );
    assert!(claim["lease_until"].is_string());
    assert!(claim["lease_until"].as_str().unwrap() > before["lease_until"].as_str().unwrap());
    for field in ["terminal", "host", "worktree"] {
        assert_eq!(claim[field], before[field]);
    }
    let message = host.ledger()["messages"][1].clone();
    assert_eq!(message["source"], "human-resume");
    assert!(message["actor"].as_str().unwrap().starts_with("human:"));
    assert_eq!(message["state"], "acknowledged");
    host.respond(2, json!({"text":"Resumed human instruction completed."}));
    host.completed(1);
}

#[test]
fn inbox_production_condition_wakes_preserve_pending_reason_and_direct_close() {
    for mode in ["pass", "failure", "timeout", "unavailable", "direct-close"] {
        let host = super::managed_fixture::Managed::new(false, false, false, false);
        host.finish_briefing();
        if mode == "timeout" {
            host.configure(|config| config["queue"]["timeout"] = "1s".into());
        }
        let condition = match mode {
            "pass" | "direct-close" => "exit 0",
            "timeout" => "printf 'condition stalled'; exec sleep 10",
            _ => "printf 'repair this failure'; exit 1",
        };
        host.rex.ok(&[
            "wait",
            &host.issue,
            "--force",
            "--condition",
            condition,
            "--on-pass",
            if mode == "direct-close" {
                "close"
            } else {
                "wake"
            },
            "--reason",
            "Publish the pending release",
        ]);
        if mode == "unavailable" {
            let pid = host.binding().pid;
            host.signal("-KILL");
            host.until("unavailable host", || {
                trk_core::system::process_identity(pid).is_none()
            });
        }
        let result = host.rex.ok(&["queue", "run", &host.issue])["results"][0].clone();
        if mode == "direct-close" || mode == "unavailable" {
            assert_eq!(
                host.history()["state"],
                if mode == "direct-close" {
                    "closed"
                } else {
                    "open"
                }
            );
            assert!(host.history()["claim"].is_null());
            assert!(host.file("request-2.json").is_none());
            assert_eq!(host.ledger()["messages"].as_array().unwrap().len(), 1);
            if mode == "unavailable" {
                assert!(
                    host.history()["notes"]
                        .to_string()
                        .contains("repair this failure")
                );
            }
        } else {
            assert_eq!(
                result["result"],
                if mode == "pass" {
                    "pass_woken"
                } else {
                    "woken"
                },
                "{mode}: {result:#}"
            );
            let request = host.request(2);
            let message = host.ledger()["messages"][1].clone();
            assert_eq!(
                message["source"],
                if mode == "pass" {
                    "condition-pass-wake"
                } else {
                    "condition-wake"
                }
            );
            assert_eq!(host.history()["claim"]["actor"], host.actor);
            assert!(host.history()["claim"]["lease_until"].is_string());
            if mode == "pass" {
                assert!(
                    request["messages"]
                        .to_string()
                        .contains("Publish the pending release")
                );
            }
            if mode == "timeout" {
                assert_eq!(result["timed_out"], true);
            }
            host.respond(2, json!({"text":"Condition wake completed."}));
            host.completed(1);
        }
    }
}

#[test]
fn inbox_production_failure_wake_cap_does_not_enqueue_extra_work() {
    let host = super::managed_fixture::Managed::new(false, false, false, false);
    host.finish_briefing();
    host.configure(|config| config["queue"]["max_wakes"] = 1.into());
    for attempt in 0..2 {
        host.rex.ok(&[
            "wait",
            &host.issue,
            "--force",
            "-c",
            "printf 'capped failure evidence'; exit 1",
        ]);
        let result = host.rex.ok(&["queue", "run", &host.issue])["results"][0].clone();
        if attempt == 0 {
            assert_eq!(result["result"], "woken", "{result:#}");
            host.request(2);
            host.respond(2, json!({"text":"One allowed failure wake."}));
            host.completed(1);
        } else {
            assert_eq!(result["wake"]["status"], "wake_cap_exhausted", "{result:#}");
            assert_eq!(host.history()["state"], "open");
            assert!(
                host.history()["notes"]
                    .to_string()
                    .contains("capped failure evidence")
            );
            assert_eq!(host.ledger()["messages"].as_array().unwrap().len(), 2);
            assert!(host.file("request-3.json").is_none());
        }
    }
}

#[test]
fn inbox_production_unsupported_effects_and_copied_host_identity_are_refused() {
    let host = super::managed_fixture::Managed::new(false, false, true, false);
    host.request(1);
    let binding = host.binding();
    let grant = host.ledger()["messages"][0]["grant"].clone();
    for request in [
        json!({"op":"effect","grant":grant,"action":{"action":"shell","command":"touch forbidden"}}),
        json!({"op":"effect","grant":grant,"action":{"action":"note","text":"copied identity must not write"}}),
        json!({"op":"authorize","grant":grant}),
        json!({"op":"register","run_id":host.run,"instance_id":binding.instance_id,
            "conversation":binding.conversation,"cwd":binding.cwd}),
    ] {
        let mut child = host
            .rex
            .cmd()
            .env("TRK_RUN_ID", &host.run)
            .env("TRK_ACTOR", &host.actor)
            .args(["--json", "__inbox"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(request.to_string().as_bytes())
            .unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(!output.status.success(), "{output:?}");
    }
    assert!(
        !host.history()["notes"]
            .to_string()
            .contains("copied identity must not write")
    );
    host.respond(1, json!({"tool":"trk_write","arguments":{"path":"../escaped.txt","text":"forbidden traversal"}}));
    // Owner refusal poisons this turn; no model retry can obtain mutation authority.
    host.until("unsupported mutation settlement", || {
        host.history()["state"] == "open"
    });
    assert_eq!(host.ledger()["messages"][0]["state"], "uncertain");
    assert!(host.file("request-2.json").is_none());
    assert!(
        !std::path::Path::new(&binding.cwd)
            .parent()
            .unwrap()
            .join("escaped.txt")
            .exists()
    );
}

#[test]
fn inbox_production_provider_failure_does_not_retry_or_drain_pending_messages() {
    let host = super::managed_fixture::Managed::new(false, false, false, false);
    host.request(1);
    let binding = host.binding();
    host.signal("-STOP");
    host.send("Do not drain after provider failure");
    host.respond(1, json!({"status":500}));
    host.until("provider failure response", || {
        host.file("finished-1.json").is_some()
    });
    host.signal("-CONT");
    host.until("failed provider host exit", || {
        trk_core::system::process_identity(binding.pid).is_none()
    });
    assert_eq!(host.ledger()["messages"][0]["state"], "uncertain");
    assert_eq!(host.ledger()["messages"][1]["state"], "revoked");
    assert!(host.file("request-2.json").is_none());
}

#[test]
fn inbox_production_inflight_remote_response_cannot_restore_expired_authority() {
    use trk_core::inbox::{ExecutionGrant, InboxEffect};
    let host = super::managed_fixture::Managed::new(false, false, true, false);
    host.request(1);
    let binding = host.binding();
    let grant: ExecutionGrant =
        serde_json::from_value(host.ledger()["messages"][0]["grant"].clone()).unwrap();
    host.signal("-STOP");
    host.expire();
    host.respond(1, json!({"tool":"trk_write","arguments":{"path":"expired.txt","text":"stale inference output"}}));
    host.until("ordinary remote inference completion", || {
        host.file("finished-1.json").is_some()
    });
    assert!(
        host.owner_effect(
            &binding,
            &grant,
            &InboxEffect::Write {
                path: "expired.txt".into(),
                text: "stale owner attempt".into(),
            }
        )
        .is_err()
    );
    host.signal("-CONT");
    host.until("expired in-flight host exit", || {
        trk_core::system::process_identity(binding.pid).is_none()
    });
    assert!(
        !std::path::Path::new(&binding.cwd)
            .join("expired.txt")
            .exists()
    );
    assert_eq!(host.ledger()["messages"][0]["state"], "uncertain");
    assert!(host.file("request-2.json").is_none());
}

#[test]
fn inbox_production_terminal_tools_end_the_host_without_an_extra_provider_turn() {
    for close in [false, true] {
        let host = super::managed_fixture::Managed::new(false, false, false, false);
        host.request(1);
        let binding = host.binding();
        host.respond(1, if close {
            json!({"tool":"trk_close","arguments":{"message":"Completed through the owned tracker sink"}})
        } else {
            json!({"tool":"trk_release","arguments":{"reason":"Release through the owned tracker sink"}})
        });
        host.until("terminal tracker effect", || {
            host.history()["state"] == if close { "closed" } else { "open" }
        });
        host.until("terminal effect host exit", || {
            trk_core::system::process_identity(binding.pid).is_none()
        });
        assert!(host.history()["claim"].is_null());
        assert!(host.file("request-2.json").is_none());
    }
}
