//! Admission uses only the accepted snapshot and this binary's embedded contracts.
//! The runner still revalidates policy and executable bytes before invoking them.
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::LazyLock;

use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::config_v2::effective::Resolver;
use crate::config_v2::gate_discovery::fingerprint;
use crate::config_v2::gate_execution::GateExecutionBinding;
use crate::config_v2::gates::{GateBroker, GateHandler};
use crate::config_v2::graph::{ImportGraph, ResourceKind};
use crate::config_v2::resources::{
    BuiltinResources, BundleId, PreLockResources, ResourceProvider, Standard300Resources,
};
use crate::waits::{AcceptedWait, GatePurpose, GatedWait, WaitPayload};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum GateClass {
    Timer,
    Github,
    Production,
    Build,
    Exclusive,
}

struct Contract {
    class: GateClass,
    fingerprint: String,
    executable: String,
    digest: String,
    brokers: BTreeMap<String, GateBroker>,
    permissions: Value,
    receipt: Value,
    schedule: Value,
    policy: Value,
    completion_policy: Value,
}

// Resolve just the embedded declarations once. The discovery fingerprint includes
// defining lineage (including bundle version), not the public alias used to wait.
type Contracts = Result<[Contract; 4], String>;
static STANDARD: LazyLock<Contracts> = LazyLock::new(|| contracts(&BuiltinResources));
static STANDARD_300: LazyLock<Contracts> = LazyLock::new(|| contracts(&Standard300Resources));
static PRIOR: LazyLock<Contracts> = LazyLock::new(|| contracts(&PreLockResources));

fn contracts(provider: &dyn ResourceProvider) -> Contracts {
    let bundle = provider
        .bundle("builtin:standard@1")
        .ok_or("missing standard bundle")?;
    let root = BundleId::Builtin {
        identifier: bundle.identifier.clone(),
        version: bundle.version.clone(),
        binary: bundle.binary.clone(),
        manifest: "gates.toml".into(),
    };
    let graph = ImportGraph::load_root(root, None, provider).map_err(|e| e.to_string())?;
    let resolver = Resolver::new(&graph);
    let contract = |name: &str, class| -> Result<Contract, String> {
        let reference = graph
            .resolve(&graph.root, ResourceKind::Gate, name, &[])
            .map_err(|e| e.to_string())?;
        let gate = resolver.gate(&reference).map_err(|e| e.to_string())?;
        let fingerprint = fingerprint(&gate);
        let GateHandler::Executable {
            argv,
            brokers,
            mut context,
            ..
        } = gate
            .handler
            .ok_or_else(|| format!("{name} has no handler"))?
            .value
        else {
            return Err(format!("{name} requires an executable"));
        };
        let path = Path::new(
            argv.first()
                .ok_or_else(|| format!("{name} has no executable"))?,
        );
        let bytes = bundle.text(path)?.as_bytes();
        let executable = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| format!("{name} has an invalid executable name"))?;
        let permissions = gate
            .permissions
            .ok_or_else(|| format!("{name} has no permissions"))?;
        Ok(Contract {
            class,
            fingerprint,
            executable: executable.into(),
            digest: data_encoding::HEXLOWER.encode(&Sha256::digest(bytes)),
            brokers,
            permissions: serde_json::to_value(permissions.value).map_err(|e| e.to_string())?,
            receipt: serde_json::to_value(gate.receipt.map(|field| field.value))
                .map_err(|e| e.to_string())?,
            schedule: serde_json::to_value(gate.schedule.map(|field| field.value))
                .map_err(|e| e.to_string())?,
            policy: context.remove("policy").unwrap_or_default(),
            completion_policy: serde_json::to_value(
                gate.completion_policy.map(|field| field.value),
            )
            .map_err(|e| e.to_string())?,
        })
    };
    Ok([
        contract("gates.timer", GateClass::Timer)?,
        contract("gates.pr_merged", GateClass::Github)?,
        contract("gates.production_check", GateClass::Production)?,
        contract("gates.local_merged", GateClass::Build)?,
    ])
}

pub(super) fn classify(wait: &AcceptedWait) -> crate::Result<GateClass> {
    let WaitPayload::Gated { gate } = &wait.payload else {
        return Ok(GateClass::Exclusive);
    };
    let releases: &[_] = if wait.obligations.get("requirements").is_some() {
        &[&STANDARD, &STANDARD_300]
    } else {
        &[&PRIOR]
    };
    for release in releases {
        let contracts = release.as_ref().map_err(|message| {
            crate::Error::new(
                crate::Code::Internal,
                format!("invalid embedded gate contracts: {message}"),
            )
        })?;
        if let Some(contract) = contracts.iter().find(|contract| {
            contract.fingerprint == gate.definition_fingerprint && contract.matches(wait, gate)
        }) {
            return Ok(contract.class);
        }
    }
    Ok(GateClass::Exclusive)
}

impl Contract {
    fn matches(&self, wait: &AcceptedWait, gate: &GatedWait) -> bool {
        let handler = &gate.handler;
        let context = &gate.context;
        if context["definition_fingerprint"] != self.fingerprint
            || context["policy"] != self.policy
            || context["completion_policy"] != self.completion_policy
            || wait.obligations["permissions"] != self.permissions
            || wait.obligations["receipt"] != self.receipt
            || wait.obligations["schedule"] != self.schedule
            || handler["kind"] != "executable"
            || handler["protocol"] != "gate-v1"
            || !self.pinned(handler)
        {
            return false;
        }
        if self.class == GateClass::Production {
            return gate.purpose == GatePurpose::Prerequisite && isolated(gate);
        }
        if handler.get("executor").is_some() || handler.get("execution").is_some() {
            return false;
        }
        if self.class == GateClass::Timer {
            return gate.purpose == GatePurpose::Prerequisite
                && gate.schedule.deadline.is_some()
                && context["deadline"].as_str() == gate.schedule.deadline.as_deref();
        }
        gate.purpose == GatePurpose::Completion
            && wait.repository.as_ref().is_some_and(|repo| {
                context["repository_id"] == repo.id
                    && context["repository"] == repo.checkout.git_common_dir
                    && context["git_identity"] == repo.checkout.git_identity
                    && context["primary_worktree"] == repo.checkout.primary_root
            })
    }

    // A definition alone does not bind the executable. Standard brokers invoke
    // the very same content-addressed artifact with their own fixed arguments.
    fn pinned(&self, handler: &Value) -> bool {
        let Some(path) = command(handler, &[]) else {
            return false;
        };
        let Some(brokers) = handler["brokers"].as_object() else {
            return false;
        };
        path.file_name().and_then(|name| name.to_str()) == Some(self.executable.as_str())
            && path.parent().and_then(Path::to_str) == handler["cwd"].as_str()
            && path
                .parent()
                .and_then(Path::file_name)
                .and_then(|s| s.to_str())
                == Some(self.digest.as_str())
            && handler["pin"]["sha256"]
                .as_str()
                .and_then(|s| s.strip_prefix("sha256:"))
                == Some(self.digest.as_str())
            && brokers.len() == self.brokers.len()
            && self.brokers.iter().all(|(permission, expected)| {
                brokers.get(permission).is_some_and(|broker| {
                    broker["pin"] == handler["pin"]
                        && broker["cwd"] == handler["cwd"]
                        && broker["recoverable"] == expected.recoverable
                        && expected
                            .argv
                            .get(1..)
                            .is_some_and(|args| command(broker, args) == Some(path))
                })
            })
    }
}

fn command<'a>(handler: &'a Value, args: &[String]) -> Option<&'a Path> {
    let (program, tail) = handler["argv"].as_array()?.split_first()?;
    let path = Path::new(program.as_str()?);
    (path.is_absolute() && program == &handler["pin"]["path"] && tail == args).then_some(path)
}

fn isolated(gate: &GatedWait) -> bool {
    let handler = &gate.handler;
    let executor = &handler["executor"];
    let Ok(binding) = GateExecutionBinding::deserialize(&handler["execution"]) else {
        return false;
    };
    let BundleId::File(manifest) = &binding.origin.bundle else {
        return false;
    };
    let Some(cwd) = manifest.parent() else {
        return false;
    };
    let Some((program, args)) = binding.profile.argv.split_first() else {
        return false;
    };
    gate.context["execution"] == handler["execution"]
        && binding.workflow.kind == ResourceKind::Workflow
        && gate.context["workflow"]
            .as_str()
            .and_then(|s| s.strip_prefix("workflows."))
            == Some(binding.workflow.name.as_str())
        && binding.profile.validate().is_ok()
        && handler["script_parameter"] == "script"
        && handler["recoverable"] == true
        && executor["protocol"] == "script-executor-v1"
        && executor["recoverable"] == true
        && executor["cwd"].as_str() == cwd.to_str()
        && command(executor, args).is_some_and(|path| path == cwd.join(program))
        && executor["pin"]["sha256"]
            .as_str()
            .and_then(|s| s.strip_prefix("sha256:"))
            .is_some_and(|digest| {
                digest.len() == 64 && digest.bytes().all(|b| b.is_ascii_hexdigit())
            })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Produce a persisted wait using the public reference, independently of the
    // local declaring names used to index the embedded contracts.
    fn snapshot(reference: &str) -> Value {
        let graph = ImportGraph::load_root(
            BundleId::File("/project/config.toml".into()),
            Some(
                r#"schema = 2
                [imports]
                alias = "builtin:standard@1"
                [gates.timer]
                extends = "alias.gates.timer"
                timeout = "7s"
                "#,
            ),
            &BuiltinResources,
        )
        .unwrap();
        let resolved = graph
            .resolve(&graph.root, ResourceKind::Gate, reference, &[])
            .unwrap();
        let gate = Resolver::new(&graph).gate(&resolved).unwrap();
        let fingerprint = fingerprint(&gate);
        let GateHandler::Executable {
            argv,
            brokers,
            context,
            ..
        } = gate.handler.unwrap().value
        else {
            unreachable!()
        };
        let path = Path::new(&argv[0]);
        let bytes = BuiltinResources
            .bundle("builtin:standard@1")
            .unwrap()
            .text(path)
            .unwrap();
        let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(bytes));
        let cwd = format!("/checks/artifacts/{digest}");
        let path = Path::new(&cwd).join(path.file_name().unwrap());
        let pin = json!({"path": path, "sha256": format!("sha256:{digest}")});
        let mut pinned = json!({});
        for (permission, broker) in brokers {
            pinned[permission] = json!({
                "argv": [path, broker.argv[1]], "cwd": cwd, "pin": pin,
                "recoverable": broker.recoverable,
            });
        }
        let deadline = "2026-12-17T12:00:00Z";
        json!({
            "kind": "gated", "wait_id": "wait", "revision": 1, "accepted_at": "2026-12-17T11:00:00Z",
            "pending_work": "observe", "gate": reference, "definition_fingerprint": fingerprint,
            "repository": {"id":"repo", "git_common_dir":"/repo/.git", "git_identity":"1:2", "primary_root":"/repo"},
            "purpose": gate.purpose.unwrap().value, "on_pass":"wake", "inputs": {},
            "display": gate.display.unwrap().value,
            "schedule": {"interval_seconds":300, "timeout_ms":30000, "deadline":deadline, "next_check_at":deadline},
            "context": {
                "definition_fingerprint":fingerprint, "deadline":deadline, "workflow":"workflows.ops",
                "policy":context.get("policy"), "completion_policy":gate.completion_policy.map(|f| f.value),
                "repository_id":"repo", "repository":"/repo/.git", "git_identity":"1:2", "primary_worktree":"/repo",
            },
            "handler": {
                "kind":"executable", "protocol":"gate-v1", "brokers":pinned,
                "argv":[path], "cwd":cwd, "pin":pin,
            },
            "obligations": {
                "requirements": {},
                "permissions":gate.permissions.unwrap().value,
                "receipt":gate.receipt.map(|f| f.value),
                "schedule":gate.schedule.map(|f| f.value),
            },
        })
    }

    fn class(snapshot: &Value) -> GateClass {
        classify(&AcceptedWait::deserialize(snapshot).unwrap()).unwrap()
    }

    #[test]
    fn alias_is_trusted_but_an_override_using_the_same_artifact_is_not() {
        let mut timer = snapshot("alias.gates.timer");
        assert_eq!(class(&timer), GateClass::Timer);
        let custom = snapshot("gates.timer");
        assert_eq!(custom["handler"], timer["handler"]);
        assert_eq!(class(&custom), GateClass::Exclusive);
        timer["handler"]["executor"] = json!({"argv":["/unrelated"]});
        assert_eq!(class(&timer), GateClass::Exclusive);
    }

    #[test]
    fn copied_fingerprints_do_not_authorize_replaced_brokers_or_incomplete_old_policies() {
        let mut pr = snapshot("alias.gates.pr-merged");
        assert_eq!(class(&pr), GateClass::Github);
        pr["handler"]["brokers"]["provider:read"]["argv"][1] = json!("--publish");
        assert_eq!(class(&pr), GateClass::Exclusive);
        let mut landing = snapshot("alias.gates.local-merged");
        assert_eq!(class(&landing), GateClass::Build);
        landing["obligations"]
            .as_object_mut()
            .unwrap()
            .remove("permissions");
        assert_eq!(class(&landing), GateClass::Exclusive);
    }

    #[test]
    fn production_requires_the_same_isolated_operator_binding_on_both_sides() {
        let mut wait = snapshot("alias.gates.production-check");
        assert_eq!(class(&wait), GateClass::Exclusive);
        let sha = format!("sha256:{}", "a".repeat(64));
        let binding = json!({
            "context":"probe",
            "workflow":{"bundle":{"File":"/project/config.toml"}, "kind":"Workflow", "name":"ops"},
            "origin":{"bundle":{"File":"/project/config.toml"}, "field":["gate_executors","probe"],
                      "span":{"start":0,"end":1}, "line":1, "column":1},
            "profile":{
                "enabled":true, "argv":["./probe"], "policy_id":"readonly", "image_digest":sha,
                "target":"service", "audience":"broker", "read_scopes":["metrics:read"],
                "egress":"broker", "audit_identity":"operator",
                "isolation":{"disposable":true, "unprivileged":true, "no_host_access":true,
                    "readonly_image":true, "bounded_resources":true, "broker_only_egress":true,
                    "readonly_broker":true, "workload_identity":true, "secret_free":true},
                "limits":{"cpu_ms":1000, "memory_bytes":65536, "scratch_bytes":4096,
                          "processes":1, "requests":1},
            },
        });
        wait["handler"]["recoverable"] = json!(true);
        wait["handler"]["script_parameter"] = json!("script");
        wait["handler"]["executor"] = json!({
            "protocol":"script-executor-v1", "recoverable":true, "cwd":"/project",
            "argv":["/project/probe"], "pin":{"path":"/project/probe", "sha256":sha},
        });
        wait["handler"]["execution"] = binding.clone();
        wait["context"]["execution"] = binding;
        assert_eq!(class(&wait), GateClass::Production);
        wait["context"]["execution"]["profile"]["isolation"]["no_host_access"] = json!(false);
        assert_eq!(class(&wait), GateClass::Exclusive);
        wait["handler"]["execution"]["profile"]["isolation"]["no_host_access"] = json!(false);
        assert_eq!(class(&wait), GateClass::Exclusive);
    }
}
