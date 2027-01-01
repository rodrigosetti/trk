//! Policy-bound gate discovery, acceptance and execution-pin revalidation.

mod github;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;

use sha2::{Digest, Sha256};

use serde::Deserialize;
use serde_json::{Value, json};
use trk_app::tracking::lifecycle::{Gate, GateOrigin, Read as LifecycleRead, ScriptInput};
use trk_core::config_v2::gate_discovery::{self, DiscoveredGate, GateDiscovery, GateWorkspace};
use trk_core::config_v2::gates::{
    GateFirstCheck, GateHandler, GateOnPass, GateParameter, MAX_SCRIPT_BYTES, ScriptSubmission,
};
use trk_core::config_v2::graph::BundleId;
use trk_core::config_v2::resources::{PreLockResources, ResourceProvider, Standard300Resources};
use trk_core::error::{Code, Error, Result};
use trk_core::view::With;
use trk_core::waits::{GateSchedule, GatedWait};

use crate::env::Env;
use crate::render::Out;

pub(crate) use github::github_pr;

#[derive(Debug)]
pub(crate) struct ObservedPr {
    pub(crate) pr: trk_core::adoption::PullRequest,
    pub(crate) branch: String,
    pub(crate) base: String,
    pub(crate) head: String,
    pub(crate) state: String,
}

fn invalid(error: impl std::fmt::Display) -> Error {
    Error::new(Code::ConfigInvalid, error.to_string())
}

pub(crate) fn run(env: &Env, id: &str) -> Result<Out> {
    let discovery = for_issue(env, id)?;
    Ok(Out::Text(
        discovery.details(),
        serde_json::to_value(discovery)?,
    ))
}

/// A new launch explicitly selects current policy; a live session does not.
pub(crate) fn current(
    env: &Env,
    issue: &Value,
    worktree: Option<&Path>,
    branch: Option<&str>,
) -> Result<GateDiscovery> {
    let id = shown_id(issue)?;
    let schema = &env.schema2;
    let binding = &issue["work_binding"];
    let worktree = worktree.or_else(|| binding["worktree"].as_str().map(Path::new));
    let default_worktree = issue["repository"]["id"]
        .as_str()
        .filter(|_| worktree.is_none())
        .map(|repo| env.loc.issue_worktree(schema, id, Some(repo)))
        .transpose()?;
    let workspace = workspace(
        issue["repository"]["git_common_dir"].as_str(),
        worktree.or(default_worktree.as_deref()),
        binding["base"]
            .as_str()
            .map(str::to_owned)
            .or_else(|| env.user.run.base.clone()),
        branch
            .or_else(|| binding["branch"].as_str())
            .unwrap_or_default(),
    );
    let mut discovery = discover_type(env, id, issue["type"].as_str(), &workspace)?;
    show_bound_pr(&mut discovery, binding);
    Ok(discovery)
}

// Discovery is offline. Show the exact PR default rather than a sample number
// that would be refused; admission still validates against the catalog.
fn show_bound_pr(discovery: &mut GateDiscovery, binding: &Value) {
    let Some(number) = binding["pr"]["number"].as_i64() else {
        return;
    };
    for gate in &mut discovery.gates {
        if gate.purpose != trk_core::config_v2::gates::GatePurpose::Completion
            || !gate.permissions.iter().any(|p| p == "provider:read")
        {
            continue;
        }
        if let Some((
            _,
            GateParameter::Integer {
                required, default, ..
            },
        )) = gate
            .parameters
            .iter_mut()
            .find(|(name, _)| name.as_str() == "pr")
        {
            *required = false;
            *default = Some(number);
            if let Some((prefix, rest)) = gate.example.split_once(" --param pr=") {
                gate.example = format!(
                    "{prefix} {}",
                    rest.split_once(' ').map_or("", |(_, suffix)| suffix)
                );
            }
        }
    }
}

fn discover_type(
    env: &Env,
    id: &str,
    issue_type: Option<&str>,
    workspace: &GateWorkspace,
) -> Result<GateDiscovery> {
    let schema = &env.schema2;
    let (active, _) = schema.catalog.select_type(issue_type).map_err(invalid)?;
    let workflow = &active.route.value.workflow;
    let landing = schema
        .catalog
        .bindings
        .get(&workflow.identity)
        .map(|binding| &binding.value.landing);
    gate_discovery::discover(&schema.catalog, id, workflow, landing, workspace).map_err(invalid)
}

pub(crate) fn verification_pin(env: &Env) -> String {
    let mut pin = String::from("sha256:");
    data_encoding::HEXLOWER
        .encode_append(&Sha256::digest(env.user.run.verify.as_bytes()), &mut pin);
    pin
}

pub(crate) fn for_issue(env: &Env, id: &str) -> Result<GateDiscovery> {
    crate::server::read(env, LifecycleRead::Gates { id: id.to_owned() })
}

pub(crate) fn for_issue_from_store(
    env: &Env,
    id: &str,
    store: &trk_core::Store,
) -> Result<GateDiscovery> {
    let origin = Origin::read(env, id, store)?;
    let selected = origin.environment(env)?;
    let env = selected.as_ref().unwrap_or(env);
    let workflow = origin.workflow(env)?;
    discover_origin(env, &origin, workflow)
}

/// All lifecycle provenance used by discovery and admission comes from this
/// single read transaction. Filesystem and executable inspection happens later.
struct Origin {
    issue: Value,
    claim: Option<trk_core::model::Claim>,
    plan: Option<Value>,
    branch: String,
    revision: i64,
}

fn shown_id(issue: &Value) -> Result<&str> {
    issue["id"]
        .as_str()
        .ok_or_else(|| Error::new(Code::Internal, "issue has no identity"))
}

fn originating_claim(
    c: &trk_core::Ctx<'_>,
    issue: &Value,
) -> Result<Option<trk_core::model::Claim>> {
    let id = shown_id(issue)?;
    if issue["state"] == "waiting" {
        Ok(c.accepted_wait(id)?
            .and_then(|wait| wait.original_claim)
            .or(c
                .latest_claim(id)?
                .filter(|claim| claim.release_reason.as_deref() == Some("waiting"))))
    } else {
        c.active_claim(id)
    }
}

impl Origin {
    fn read(env: &Env, id: &str, store: &trk_core::Store) -> Result<Self> {
        store.read(env.actor.as_deref(), |c| {
            let issue = c.show(id, With::default())?;
            let id = shown_id(&issue)?;
            let claim = originating_claim(c, &issue)?;
            let events = c.log(id)?;
            let run_id = claim.as_ref().and_then(|claim| claim.run_id.as_deref());
            let plan = events.iter().rev().find_map(|event| {
                let plan = event.payload.get("launch_plan")?;
                let matches = if let Some(run_id) = run_id {
                    plan["run_id"]
                        .as_str()
                        .or_else(|| plan["identity"]["run_id"].as_str())
                        == Some(run_id)
                } else {
                    claim
                        .as_ref()
                        .is_some_and(|claim| event.payload["claim"].as_i64() == Some(claim.id))
                };
                matches.then(|| plan.clone())
            });
            let branch = crate::run::issue_branch_binding(c, id, run_id)?
                .unwrap_or_else(|| crate::run::issue_branch(id));
            let revision = c.issue_revision(id)?;
            Ok(Self {
                issue,
                claim,
                plan,
                branch,
                revision,
            })
        })
    }

    // Only the originating launch, never a later issue binding, supplies PR
    // defaults or workspace and delivery authority for a live session.
    fn binding(&self) -> &Value {
        self.plan
            .as_ref()
            .map_or(&Value::Null, |plan| &plan["work_binding"])
    }

    fn environment(&self, env: &Env) -> Result<Option<Env>> {
        let mut selected = env.for_issue(&self.issue)?;
        if self.plan.as_ref().is_some_and(uses_standard_300) {
            let mut prior = match selected {
                Some(env) => env,
                None => env.reload()?,
            };
            resolve_prior_catalog(&mut prior, &Standard300Resources)?;
            selected = Some(prior);
        }
        Ok(selected)
    }

    fn workflow<'a>(
        &self,
        env: &'a Env,
    ) -> Result<Option<&'a trk_core::config_v2::effective::EffectiveWorkflow>> {
        let catalog = &env.schema2.catalog;
        if let Some(plan) = &self.plan {
            Ok(recorded_workflow(env, plan))
        } else if self
            .claim
            .as_ref()
            .is_some_and(|claim| claim.run_id.is_some())
        {
            Ok(None)
        } else {
            let (active, _) = catalog
                .select_type(self.issue["type"].as_str())
                .map_err(invalid)?;
            Ok(catalog
                .resources
                .workflows
                .get(&active.route.value.workflow.identity))
        }
    }
}

// A recorded reference selects a compatibility tree, never an authorization.
// discover_plan still requires exact workflow, landing and gate fingerprints.
fn uses_standard_300(plan: &Value) -> bool {
    let prior = |reference: &Value| {
        let builtin = &reference["identity"]["bundle"]["Builtin"];
        builtin["identifier"] == "builtin:standard@1" && builtin["binary"] == "trk/3.0.0"
    };
    prior(&plan["workflow"]["reference"])
        || prior(&plan["landing"]["reference"])
        || plan["gates"]["gates"].as_array().is_some_and(|gates| {
            gates.iter().any(|gate| {
                gate["origins"]
                    .as_array()
                    .is_some_and(|origins| origins.iter().any(prior))
            })
        })
}

// Reuse the validated installation and repository graphs, including unrelated
// current exports. Never execute recorded TOML or drop gates from a selection.
fn resolve_prior_catalog(env: &mut Env, provider: &'static dyn ResourceProvider) -> Result<()> {
    use trk_core::config_v2::catalog::Catalog;
    let schema = &mut env.schema2;
    schema
        .project
        .use_prior_gate_policy(provider)
        .map_err(invalid)?;
    schema.catalog = match &mut schema.user {
        Some(user) => {
            user.use_prior_gate_policy(provider).map_err(invalid)?;
            Catalog::for_repository(user, &schema.project)
        }
        None => Catalog::resolve(None, &schema.project),
    }
    .map_err(invalid)?;
    Ok(())
}

fn recorded_workflow<'a>(
    env: &'a Env,
    plan: &Value,
) -> Option<&'a trk_core::config_v2::effective::EffectiveWorkflow> {
    env.schema2
        .catalog
        .resources
        .workflows
        .iter()
        .find(|(identity, _)| {
            serde_json::to_value(identity).ok().as_ref()
                == Some(&plan["workflow"]["reference"]["identity"])
        })
        .map(|(_, workflow)| workflow)
}

fn discover_origin(
    env: &Env,
    origin: &Origin,
    definition: Option<&trk_core::config_v2::effective::EffectiveWorkflow>,
) -> Result<GateDiscovery> {
    let issue = &origin.issue;
    let claim = &origin.claim;
    let id = shown_id(issue)?;
    let run_id = claim.as_ref().and_then(|claim| claim.run_id.as_deref());
    let worktree = claim.as_ref().and_then(|claim| claim.worktree.as_deref());
    let plan = origin.plan.as_ref();
    let Some(plan) = plan else {
        if run_id.is_some() {
            return Ok(GateDiscovery::manual_only(
                id,
                "The live session has no recorded workflow/landing plan; select current policy in a new session",
            ));
        }
        let mut discovery = current(env, issue, worktree.map(Path::new), Some(&origin.branch))?;
        if claim.is_some() && !issue["work_binding"].is_null() {
            for gate in &mut discovery.gates {
                if gate.purpose == trk_core::config_v2::gates::GatePurpose::Completion {
                    gate.availability = "disabled".into();
                    gate.disabled_reason = Some(format!(
                        "Adopted work requires its own launch; end the ordinary claim and use trk run {id}"
                    ));
                }
            }
        }
        return Ok(discovery);
    };
    let base = plan["base"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| env.user.run.base.clone());
    let workspace = workspace(
        issue["repository"]["git_common_dir"].as_str(),
        worktree.map(Path::new),
        base,
        &origin.branch,
    );
    let mut discovery = discover_plan(env, id, plan, definition, &workspace)?;
    show_bound_pr(&mut discovery, origin.binding());
    Ok(discovery)
}

fn discover_plan(
    env: &Env,
    id: &str,
    plan: &Value,
    definition: Option<&trk_core::config_v2::effective::EffectiveWorkflow>,
    workspace: &GateWorkspace,
) -> Result<GateDiscovery> {
    let schema = &env.schema2;
    let workflow = definition.and_then(|definition| definition.lineage.last());
    let Some(workflow) = workflow else {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded selected workflow is no longer active; select changed policy in a new session",
        ));
    };
    let landing = schema
        .catalog
        .bindings
        .get(&workflow.identity)
        .map(|binding| &binding.value.landing);
    let selected_landing = &plan["landing"]["reference"]["identity"];
    let current_landing = landing
        .map(|reference| serde_json::to_value(&reference.identity))
        .transpose()?
        .unwrap_or(Value::Null);
    if &current_landing != selected_landing {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded selected landing differs from current trusted policy; select changed policy in a new session",
        ));
    }
    let workspace_kind = serde_json::to_value(
        definition
            .and_then(|definition| definition.workspace.as_ref())
            .map(|field| field.value),
    )?;
    let deliverable = serde_json::to_value(
        definition
            .and_then(|definition| definition.deliverable.as_ref())
            .map(|field| field.value),
    )?;
    let landing_kind = serde_json::to_value(
        landing
            .and_then(|reference| schema.catalog.resources.landings.get(&reference.identity))
            .and_then(|definition| definition.kind.as_ref().map(|field| field.value)),
    )?;
    if plan["workspace"]["kind"] != workspace_kind
        || plan["workspace"]["deliverable"] != deliverable
        || plan["landing_kind"] != landing_kind
    {
        return Ok(GateDiscovery::manual_only(
            id,
            "The recorded workflow or landing contract changed; select changed policy in a new session",
        ));
    }
    let discovery = gate_discovery::discover(&schema.catalog, id, workflow, landing, workspace)
        .map_err(invalid)?;
    let current = serde_json::to_value(&discovery)?;
    let recorded_policy = policy(&plan["gates"]["gates"]);
    if recorded_policy.is_none() || recorded_policy != policy(&current["gates"]) {
        return Ok(GateDiscovery::manual_only(
            id,
            "The selected session's gate policy changed or was not recorded; select changed policy in a new session",
        ));
    }
    Ok(discovery)
}

fn policy(gates: &Value) -> Option<BTreeMap<String, String>> {
    gates
        .as_array()?
        .iter()
        .map(|gate| {
            let identity = gate["origins"].as_array()?.last()?.get("identity")?;
            Some((
                identity.to_string(),
                gate["definition_fingerprint"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

fn admission_error(error: impl std::fmt::Display) -> Error {
    Error::new(Code::InvalidField, error.to_string())
}

/// Bind blocking local script input to the gate the caller selected before
/// opening the file, even if its issue, claim or contract changes meanwhile.
pub(crate) fn gate_origin(
    env: &Env,
    store: &trk_core::Store,
    id: &str,
    name: &str,
) -> Result<GateOrigin> {
    let origin = Origin::read(env, id, store)?;
    let selected = origin.environment(env)?;
    let env = selected.as_ref().unwrap_or(env);
    let discovery = discover_origin(env, &origin, origin.workflow(env)?)?;
    let gate = discovery.select(name).map_err(admission_error)?;
    Ok(GateOrigin {
        revision: origin.revision,
        claim: origin.claim.map(|c| c.id),
        definition: gate.definition_fingerprint.clone(),
    })
}

fn origin_changed(id: &str) -> Error {
    Error::new(
        Code::InvalidState,
        "gate origin changed during admission; retry discovery",
    )
    .with_issue(id)
}

/// Prepared outside the write transaction; consumed only if its origin is still current.
pub(crate) struct Admission {
    issue: String,
    revision: i64,
    claim: Option<i64>,
    gate: GatedWait,
}

impl Admission {
    pub(crate) fn write(self, c: &trk_core::Ctx<'_>, reason: &str) -> Result<()> {
        let issue = c.show(&self.issue, With::default())?;
        if c.issue_revision(&self.issue)? != self.revision
            || originating_claim(c, &issue)?.map(|claim| claim.id) != self.claim
        {
            return Err(origin_changed(&self.issue));
        }
        let context = &self.gate.context;
        if self.gate.purpose == trk_core::waits::GatePurpose::Completion
            && (issue["work_binding"] != context["work_binding"]
                || context["worktree_identity"]
                    != trk_core::repository::file_identity(Path::new(
                        context["worktree"]
                            .as_str()
                            .ok_or_else(|| origin_changed(&self.issue))?,
                    ))?)
        {
            return Err(origin_changed(&self.issue));
        }
        c.wait_gated(&self.issue, reason, self.gate)
    }
}

pub(crate) struct Parameters<'a> {
    pub inputs: Vec<(String, Value)>,
    pub script: Option<&'a ScriptInput>,
}

// Leave room for identity and execution metadata in the bounded request.
struct RequestBytes(usize);
impl std::io::Write for RequestBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > (64 * 1024usize).saturating_sub(self.0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "gate inputs and trusted context exceed 64 KiB",
            ));
        }
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn gate_definition<'a>(
    env: &'a Env,
    selected: &DiscoveredGate,
) -> Result<&'a trk_core::config_v2::effective::EffectiveGate> {
    let origin = selected
        .origins
        .last()
        .ok_or_else(|| admission_error("gate has no origin"))?;
    env.schema2
        .catalog
        .resources
        .gates
        .get(&origin.identity)
        .ok_or_else(|| admission_error("gate definition is no longer available"))
}

/// Validate and freeze an eligible gate without invoking its executable.
pub(crate) fn accept(
    env: &Env,
    store: &trk_core::Store,
    id: &str,
    name: &str,
    params: Parameters<'_>,
    requested_on_pass: Option<GateOnPass>,
    every: Option<&str>,
) -> Result<(Admission, Option<Env>)> {
    let origin = Origin::read(env, id, store)?;
    if let Some(script) = params.script
        && (script.origin.revision != origin.revision
            || script.origin.claim != origin.claim.as_ref().map(|c| c.id))
    {
        return Err(origin_changed(id));
    }
    let selected_env = origin.environment(env)?;
    let env = selected_env.as_ref().unwrap_or(env);
    let workflow = origin.workflow(env)?;
    let discovery = discover_origin(env, &origin, workflow)?;
    let selected = discovery.select(name).map_err(admission_error)?;
    if let Some(script) = params.script
        && script.origin.definition != selected.definition_fingerprint
    {
        return Err(origin_changed(id));
    }
    let schema = &env.schema2;
    let mut inputs = submission_inputs(&selected.parameters, params)?;
    if selected.purpose == trk_core::config_v2::gates::GatePurpose::Completion {
        if origin.binding() != &origin.issue["work_binding"]
            || (!origin.binding().is_null()
                && origin.claim.as_ref().is_none_or(|c| c.run_id.is_none()))
        {
            return Err(origin_changed(id).with_hint(format!(
                 "Adopted work requires a matching managed launch; use trk run {id} after ending the current claim."
             )));
        }
        if let Some(number) = origin.binding()["pr"]["number"].as_i64()
            && !inputs.iter().any(|(name, _)| name == "pr")
        {
            inputs.push(("pr".into(), number.into()));
        }
    }
    let inputs = discovery
        .validate_inputs(&schema.catalog, name, inputs, requested_on_pass)
        .map_err(admission_error)?;
    let definition = gate_definition(env, selected)?;
    let event_driven = matches!(selected.handler, GateHandler::BlockersSatisfied {});
    let interval = match definition.validate_every(every).map_err(admission_error)? {
        Some(interval) => interval,
        None if event_driven => jiff::SignedDuration::ZERO,
        None => trk_core::config_v2::gates::parse_duration(
            selected
                .interval
                .as_deref()
                .unwrap_or(&env.user.check.interval),
        )
        .map_err(admission_error)?,
    };
    // The durable queue uses whole seconds; reject subsecond polling rather than
    // silently accepting a zero interval or changing its requested meaning.
    let interval_ms = interval.as_millis();
    if !event_driven && (interval_ms < 1000 || interval_ms % 1000 != 0) {
        return Err(admission_error(
            "gate intervals must be a whole number of seconds",
        ));
    }
    let timeout = trk_core::config_v2::gates::parse_duration(
        selected
            .timeout
            .as_deref()
            .unwrap_or(&env.user.check.timeout),
    )
    .map_err(admission_error)?
    .min(
        trk_core::config_v2::gates::parse_duration(&env.user.check.timeout)
            .map_err(admission_error)?,
    );
    let timeout = if selected.execution.is_some() {
        timeout.min(jiff::SignedDuration::from_secs(30))
    } else {
        timeout
    };
    let now = store.now();
    let deadline = definition.deadline(&inputs, now).map_err(admission_error)?;
    let next = if selected
        .schedule
        .as_ref()
        .is_some_and(|schedule| schedule.first == GateFirstCheck::Deadline)
    {
        deadline.ok_or_else(|| admission_error("deadline schedule requires a deadline"))?
    } else {
        now
    };
    let issue = &origin.issue;
    let claim = &origin.claim;
    let plan = &origin.plan;
    if requested_on_pass.unwrap_or(selected.default_on_pass) == GateOnPass::Wake
        && let Some(run_id) = claim.as_ref().and_then(|claim| claim.run_id.as_deref())
    {
        store.read(None, |c| {
            let run = c.run_record(run_id)?;
            crate::launcher::for_run(env, c, &run).map_err(admission_error)?;
            Ok(())
        })?;
    }
    let current_workflow =
        workflow.ok_or_else(|| admission_error("selected workflow is no longer active"))?;
    let context = gate_context(env, id, &origin, &discovery, selected, deadline)?;
    if !context["provider"].is_null() {
        let number = inputs
            .get("pr")
            .and_then(Value::as_i64)
            .ok_or_else(|| admission_error("GitHub completion requires a PR number"))?;
        github::admit(id, &context, number)?;
        // Provider I/O can block. Do not admit the response against a checkout,
        // head or origin that changed while it was in flight.
        let path = Path::new(
            context["worktree"]
                .as_str()
                .ok_or_else(|| origin_changed(id))?,
        );
        let primary = Path::new(
            context["primary_worktree"]
                .as_str()
                .ok_or_else(|| origin_changed(id))?,
        );
        if context["provider"] != provider(primary, path, selected)?
            || context["head_oid"] != completion_head(&origin, path)?
        {
            return Err(origin_changed(id));
        }
    }
    serde_json::to_writer(RequestBytes(0), &(&inputs, &context)).map_err(admission_error)?;
    let mut display = serde_json::from_value::<trk_core::gate::DisplaySchema>(
        serde_json::to_value(&selected.display)?,
    )?;
    if let Some(host) = context["provider"]["host"].as_str() {
        // Display links have the same authority as this accepted observation,
        // not every host that might be permitted for a future wait.
        display.link_hosts = vec![host.to_owned()];
    }
    let display = display.validated().map_err(admission_error)?;
    let gate = GatedWait {
        gate: selected.reference.clone(),
        definition_fingerprint: selected.definition_fingerprint.clone(),
        inputs: serde_json::to_value(inputs)?,
        context,
        handler: pin_handler(
            definition,
            selected,
            &env.loc.home.checks_dir().join("artifacts"),
            true,
        )?,
        display,
        schedule: GateSchedule {
            interval_seconds: i64::try_from(interval_ms / 1000)
                .map_err(|_| admission_error("gate interval overflows durable schedule"))?,
            timeout_ms: u64::try_from(timeout.as_millis())
                .map_err(|_| admission_error("gate timeout overflows protocol limit"))?,
            next_check_at: next.to_string(),
            deadline: deadline.map(|deadline| deadline.to_string()),
        },
        on_pass: match requested_on_pass.unwrap_or(selected.default_on_pass) {
            GateOnPass::Wake => trk_core::model::OnPass::Wake,
            GateOnPass::Close => trk_core::model::OnPass::Close,
        },
        purpose: serde_json::from_value(serde_json::to_value(selected.purpose)?)?,
        obligations: json!({
            "issue_type": issue["type"], "workflow": discovery.workflow,
            "landing": discovery.landing, "selected_plan": plan,
            "workspace": {
                "kind": current_workflow.workspace.as_ref().map(|field| field.value),
                "deliverable": current_workflow.deliverable.as_ref().map(|field| field.value),
            },
            "receipt": selected.receipt,
            "permissions": selected.permissions,
            "requirements": selected.requirements,
            "schedule": selected.schedule,
        }),
    };
    gate.validate()?;
    Ok((
        Admission {
            issue: discovery.issue,
            revision: origin.revision,
            claim: claim.as_ref().map(|claim| claim.id),
            gate,
        },
        selected_env,
    ))
}

fn gate_context(
    env: &Env,
    id: &str,
    origin: &Origin,
    discovery: &GateDiscovery,
    selected: &DiscoveredGate,
    deadline: Option<jiff::Timestamp>,
) -> Result<Value> {
    let schema = &env.schema2;
    let issue = &origin.issue;
    let claim = &origin.claim;
    let plan = &origin.plan;
    let default_worktree = issue["repository"]["id"]
        .as_str()
        .filter(|_| claim.is_none())
        .map(|repo| env.loc.issue_worktree(schema, &discovery.issue, Some(repo)))
        .transpose()?;
    let worktree = claim
        .as_ref()
        .and_then(|claim| claim.worktree.as_deref())
        .map(Path::new)
        .or(default_worktree.as_deref());
    let base = plan
        .as_ref()
        .and_then(|plan| plan["base"].as_str())
        .map(str::to_owned)
        .or_else(|| env.user.run.base.clone());
    let repository = &issue["repository"];
    let worktree = worktree.filter(|_| !repository.is_null());
    let workspace = workspace(
        repository["git_common_dir"].as_str(),
        worktree,
        base,
        &origin.branch,
    );
    if workspace.repository.is_some()
        && workspace.repository.as_deref() != repository["git_common_dir"].as_str()
    {
        return Err(admission_error(
            "recorded worktree belongs to another repository",
        ));
    }
    // Completion requires the recorded workspace, never the discovery fallback.
    if selected.requirements.needs("base")
        && workspace
            .base
            .as_deref()
            .is_none_or(|base| base.trim().is_empty())
    {
        return Err(admission_error("base lock requires a bound base branch"));
    }
    let completion = selected.purpose == trk_core::config_v2::gates::GatePurpose::Completion;
    let mut branch_context = serde_json::Map::new();
    if selected.requirements.needs("worktree") && !completion {
        let path = worktree
            .filter(|_| workspace.issue_worktree)
            .ok_or_else(|| {
                admission_error("worktree lock requires the bound issue Git worktree")
            })?;
        let primary = env
            .loc
            .project_git
            .as_ref()
            .ok_or_else(|| admission_error("worktree lock requires a primary Git checkout"))?;
        crate::run::verify_linked_worktree(&primary.primary, path, id, &origin.branch)
            .map_err(admission_error)?;
        branch_context.insert(
            "worktree_identity".into(),
            json!(trk_core::repository::file_identity(path)?),
        );
        branch_context.insert("worktree".into(), json!(std::fs::canonicalize(path)?));
    }
    if completion {
        if let Some(pin) = plan
            .as_ref()
            .and_then(|p| p["identity"]["verification"].as_str())
            && pin != verification_pin(env)
        {
            return Err(admission_error(
                "verification changed since launch; restore the recorded policy or start a new run",
            ));
        }
        let recorded = claim
            .as_ref()
            .and_then(|claim| claim.worktree.as_deref())
            .ok_or_else(|| {
                admission_error("branch completion requires the recorded issue Git worktree")
            })?;
        let recorded = Path::new(recorded);
        let primary =
            env.loc.project_git.as_ref().ok_or_else(|| {
                admission_error("branch completion requires a primary Git checkout")
            })?;
        crate::run::verify_linked_worktree(
            &primary.primary,
            recorded,
            &discovery.issue,
            &origin.branch,
        )
        .map_err(admission_error)?;
        let head_oid = completion_head(origin, recorded)?;
        let provider = provider(&primary.primary, recorded, selected)?;
        branch_context.insert(
            "worktree_identity".into(),
            json!(trk_core::repository::file_identity(recorded)?),
        );
        branch_context.insert("worktree".into(), json!(std::fs::canonicalize(recorded)?));
        branch_context.insert("head".into(), json!(workspace.branch));
        branch_context.insert("head_oid".into(), Value::String(head_oid));
        branch_context.insert("verify".into(), json!(env.user.run.verify));
        branch_context.insert("provider".into(), provider);
    }
    let mut context: serde_json::Map<_, _> = match &selected.handler {
        GateHandler::Executable { context, .. } => context
            .iter()
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect(),
        GateHandler::BlockersSatisfied {} => serde_json::Map::new(),
    };
    let Value::Object(trusted) = json!({
        "issue": discovery.issue, "workflow": discovery.workflow,
        "landing": discovery.landing, "repository": repository["git_common_dir"],
        "repository_id": repository["id"], "git_identity": repository["git_identity"],
        "primary_worktree": repository["primary_root"],
        "workspace": plan.as_ref().and_then(|plan| plan["workspace"]["cwd"].as_str())
            .map(Path::new).or(worktree),
        "worktree": worktree.filter(|path| path.is_dir()),
        "branch": workspace.branch, "base": workspace.base,
        "run_id": claim.as_ref().and_then(|claim| claim.run_id.as_deref()),
        "definition_fingerprint": selected.definition_fingerprint,
        "deadline": deadline.map(|deadline| deadline.to_string()),
    }) else {
        return Err(Error::new(Code::Internal, "invalid trusted gate context"));
    };
    context.extend(trusted);
    context.extend(branch_context);
    context.remove("work_binding");
    let binding = origin.binding();
    if !binding.is_null() {
        if completion {
            check_binding(id, binding, &context)?;
        }
        context.insert("work_binding".into(), binding.clone());
    }
    if let Some(policy) = selected.completion_policy {
        context.insert("completion_policy".into(), serde_json::to_value(policy)?);
    }
    let mut display_fields = serde_json::Map::new();
    for field in &selected.display.fields {
        display_fields.insert(
            field.key.as_str().to_owned(),
            serde_json::to_value(field.kind)?,
        );
    }
    context.insert("display_fields".into(), Value::Object(display_fields));
    if let Some(execution) = &selected.execution {
        context.insert("execution".into(), serde_json::to_value(execution)?);
    }
    Ok(Value::Object(context))
}

fn check_binding(
    id: &str,
    binding: &Value,
    context: &serde_json::Map<String, Value>,
) -> Result<()> {
    if [
        "repository_id",
        "git_identity",
        "worktree",
        "worktree_identity",
        "branch",
        "base",
        "workflow",
        "landing",
    ]
    .iter()
    .any(|key| context.get(*key) != binding.get(*key))
        || context.get("definition_fingerprint") != binding.get("policy")
    {
        return Err(origin_changed(id)
            .with_hint("Restore the adopted worktree and launch policy; no wait created."));
    }
    let provider = &context["provider"];
    if provider["host"] != binding["host"]
        || (!provider.is_null()
            && (provider["repository"] != binding["destination_repository"]
                || provider["head_repository"] != binding["source_repository"]))
    {
        return Err(admission_error(
            "GitHub origin does not match the adopted source and destination",
        )
        .with_issue(id)
        .with_detail("reason", "PR_ORIGIN_MISMATCH")
        .with_hint("Restore the adopted origin before waiting. No wait created."));
    }
    Ok(())
}

fn git(cwd: &Path, args: &[&str]) -> Result<String> {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env_clear()
        .env("GIT_OPTIONAL_LOCKS", "0")
        .envs(std::env::vars_os().filter(|(name, _)| !name.to_string_lossy().starts_with("GIT_")))
        .output()?;
    if !output.status.success() {
        return Err(admission_error(String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn completion_head(origin: &Origin, recorded: &Path) -> Result<String> {
    if git(recorded, &["branch", "--show-current"])? != origin.branch
        || !git(
            recorded,
            &["status", "--porcelain", "--untracked-files=all"],
        )?
        .is_empty()
    {
        return Err(admission_error(
            "branch completion requires the clean recorded issue branch",
        ));
    }
    git(recorded, &["rev-parse", "--verify", "HEAD^{commit}"])
}

pub(crate) fn provider(
    primary: &Path,
    worktree: &Path,
    selected: &DiscoveredGate,
) -> Result<Value> {
    // Only trusted gate configuration may authorize a provider host. Neither
    // wait parameters nor the queue user's GH_HOST participates in binding.
    if !selected.permissions.iter().any(|p| p == "provider:read") {
        return Ok(Value::Null);
    }
    let (host, repository) =
        github_repository(&git(primary, &["remote", "get-url", "--all", "origin"])?).ok_or_else(
            || admission_error("destination origin is not a supported GitHub remote"),
        )?;
    if !selected
        .display
        .link_hosts
        .iter()
        .any(|allowed| allowed == &host)
    {
        return Err(admission_error(
            "destination GitHub host is not configured in gate display.link_hosts",
        ));
    }
    // The destination uses origin's fetch URL; the issue head lives at
    // origin's push URL, which may be a same-host fork.
    let (head_host, head_repository) = github_repository(&git(
        worktree,
        &["remote", "get-url", "--push", "--all", "origin"],
    )?)
    .ok_or_else(|| admission_error("issue origin is not a supported GitHub remote"))?;
    if head_host != host {
        return Err(admission_error(
            "issue and destination GitHub hosts must match",
        ));
    }
    Ok(json!({"host":host, "repository":repository, "head_repository":head_repository}))
}

/// CLI input is local: the service receives typed values and immutable bytes,
/// never a filename to open on behalf of the caller.
pub(crate) fn submission(
    env: &Env,
    id: &str,
    name: String,
    params: Vec<String>,
    script_file: Option<&Path>,
    on_pass: Option<&str>,
    every: Option<String>,
) -> Result<Gate> {
    let on_pass = match on_pass {
        Some("wake") => Some(GateOnPass::Wake),
        Some("close") => Some(GateOnPass::Close),
        Some(_) => {
            return Err(trk_core::error::bad_args(
                "--on-pass requires wake or close",
            ));
        }
        None => None,
    };
    let params = params
        .into_iter()
        .map(|param| {
            let (name, value) = param
                .split_once('=')
                .ok_or_else(|| trk_core::error::bad_args("--param requires NAME=JSON"))?;
            let value = serde_json::from_str(value)
                .map_err(|error| admission_error(format!("--param {name}: {error}")))?;
            Ok((name.to_owned(), value))
        })
        .collect::<Result<Vec<_>>>()?;
    let script = if let Some(path) = script_file {
        let origin = crate::server::read(
            env,
            LifecycleRead::GateOrigin {
                id: id.to_owned(),
                name: name.clone(),
            },
        )?;
        Some(Box::new(ScriptInput {
            origin,
            input: read_script(path)?,
        }))
    } else {
        None
    };
    Ok(Gate {
        name,
        params,
        script,
        on_pass,
        every,
    })
}

fn read_script(path: &Path) -> Result<ScriptSubmission> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .map_err(|error| admission_error(format!("--script-file {}: {error}", path.display())))?
        .take((MAX_SCRIPT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(admission_error)?;
    if bytes.len() > MAX_SCRIPT_BYTES {
        return Err(admission_error(
            "--script-file exceeds the 16 KiB submission limit",
        ));
    }
    let content = String::from_utf8(bytes)
        .map_err(|error| admission_error(format!("--script-file must contain UTF-8: {error}")))?;
    let sha256 = data_encoding::HEXLOWER.encode(&Sha256::digest(content.as_bytes()));
    Ok(ScriptSubmission { content, sha256 })
}

fn submission_inputs(
    parameters: &BTreeMap<trk_core::config_v2::Name, GateParameter>,
    params: Parameters<'_>,
) -> Result<Vec<(String, Value)>> {
    let Parameters { mut inputs, script } = params;
    let mut scripts = parameters
        .iter()
        .filter(|(_, parameter)| matches!(parameter, GateParameter::Script { .. }));
    let parameter = scripts.next();
    if scripts.next().is_some() {
        return Err(admission_error(
            "a gate must declare exactly one script parameter",
        ));
    }
    let Some((name, parameter)) = parameter else {
        if script.is_some() {
            return Err(admission_error("--script-file requires a script parameter"));
        }
        return Ok(inputs);
    };
    let explicit = inputs
        .iter()
        .filter(|(key, _)| key == name.as_str())
        .count();
    let submissions = explicit
        + usize::from(script.is_some())
        + usize::from(matches!(
            parameter,
            GateParameter::Script {
                default: Some(_),
                ..
            }
        ));
    if submissions > 1 {
        return Err(admission_error(
            "multiple script submissions: --script-file, --param and script defaults are mutually exclusive",
        ));
    }
    if submissions == 0 {
        return Err(admission_error("a script submission is required"));
    }
    if let Some(script) = script {
        inputs.push((
            name.as_str().to_owned(),
            serde_json::to_value(&script.input)?,
        ));
    }
    Ok(inputs)
}

fn pin_handler(
    definition: &trk_core::config_v2::effective::EffectiveGate,
    selected: &DiscoveredGate,
    artifacts: &Path,
    materialize: bool,
) -> Result<Value> {
    let field = definition
        .handler
        .as_ref()
        .ok_or_else(|| admission_error("gate has no handler"))?;
    let GateHandler::Executable {
        argv,
        protocol,
        brokers,
        ..
    } = &field.value
    else {
        return Ok(serde_json::to_value(&field.value)?);
    };
    let origin = &field
        .origins
        .last()
        .ok_or_else(|| admission_error("handler has no origin"))?
        .bundle;
    let mut handler = pin_executable(argv, origin, artifacts, materialize)?;
    handler["kind"] = json!("executable");
    handler["protocol"] = serde_json::to_value(protocol)?;
    let mut pinned_brokers = serde_json::Map::new();
    for (capability, broker) in brokers {
        let mut pinned = pin_executable(&broker.argv, origin, artifacts, materialize)?;
        pinned["recoverable"] = json!(broker.recoverable);
        pinned_brokers.insert(capability.clone(), pinned);
    }
    handler["brokers"] = Value::Object(pinned_brokers);
    if let Some(execution) = &selected.execution {
        let mut executor = pin_executable(
            &execution.profile.argv,
            &execution.origin.bundle,
            artifacts,
            materialize,
        )?;
        executor["protocol"] = json!("script-executor-v1");
        executor["recoverable"] = json!(true);
        handler["executor"] = executor;
        handler["execution"] = serde_json::to_value(execution)?;
        handler["script_parameter"] = json!(
            selected
                .parameters
                .iter()
                .find(|(_, parameter)| matches!(parameter, GateParameter::Script { .. }))
                .ok_or_else(|| admission_error("script gate has no script parameter"))?
                .0
                .as_str()
        );
        handler["recoverable"] = json!(true);
    }
    Ok(handler)
}

fn parent_dir(path: &Path) -> Result<&Path> {
    path.parent()
        .ok_or_else(|| admission_error(format!("{} has no parent directory", path.display())))
}

fn pin_executable(
    argv: &[String],
    origin: &BundleId,
    artifacts: &Path,
    materialize: bool,
) -> Result<Value> {
    let (program, arguments) = argv
        .split_first()
        .ok_or_else(|| admission_error("empty gate command"))?;
    let path = Path::new(program);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        match origin {
            BundleId::File(manifest) => parent_dir(manifest)?.join(path),
            BundleId::Builtin {
                identifier,
                manifest,
                ..
            } => {
                use trk_core::config_v2::resources::{
                    BuiltinResources, ResourceContext, read_asset,
                };
                let asset = read_asset(
                    &ResourceContext::Embedded {
                        identifier: identifier.clone(),
                        manifest: manifest.clone(),
                    },
                    &BuiltinResources,
                    program,
                )
                .map_err(admission_error)?;
                let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(asset.text.as_bytes()));
                let directory = artifacts.join(digest);
                let executable = directory.join(
                    path.file_name()
                        .ok_or_else(|| admission_error("missing artifact filename"))?,
                );
                if materialize && !executable.exists() {
                    std::fs::create_dir_all(&directory)?;
                    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
                    file.write_all(asset.text.as_bytes())?;
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        file.as_file()
                            .set_permissions(std::fs::Permissions::from_mode(0o700))?;
                    }
                    file.as_file().sync_all()?;
                    match file.persist_noclobber(&executable) {
                        Ok(_) => {}
                        Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                        Err(error) => return Err(error.error.into()),
                    }
                }
                if std::fs::read(&executable)? != asset.text.as_bytes() {
                    return Err(admission_error(
                        "materialized gate artifact differs from pinned bundle bytes",
                    ));
                }
                executable
            }
        }
    };
    let executable = std::fs::canonicalize(&path).map_err(|error| {
        admission_error(format!(
            "cannot resolve gate handler {}: {error}",
            path.display()
        ))
    })?;
    let cwd = match origin {
        BundleId::File(manifest) => {
            std::fs::canonicalize(parent_dir(manifest)?).map_err(admission_error)?
        }
        BundleId::Builtin { .. } => parent_dir(&executable)?.to_owned(),
    };
    if matches!(origin, BundleId::File(_))
        && !Path::new(program).is_absolute()
        && !executable.starts_with(&cwd)
    {
        return Err(admission_error(
            "relative gate handler escapes its declaring manifest directory",
        ));
    }
    let mut file = std::fs::File::open(&executable).map_err(admission_error)?;
    let metadata = file.metadata().map_err(admission_error)?;
    if !metadata.is_file() {
        return Err(admission_error(
            "gate handler must be a regular executable file",
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 == 0 {
            return Err(admission_error("gate handler is not executable"));
        }
    }
    let mut digest = Sha256::new();
    let mut buffer = [0u8; 8192];
    loop {
        let read = file.read(&mut buffer).map_err(admission_error)?;
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    let mut fingerprint = String::with_capacity(71);
    fingerprint.push_str("sha256:");
    data_encoding::HEXLOWER.encode_append(&digest.finalize(), &mut fingerprint);
    let executable = executable
        .to_str()
        .ok_or_else(|| admission_error("gate handler path must be valid UTF-8"))?;
    let argv: Vec<_> = std::iter::once(executable)
        .chain(arguments.iter().map(String::as_str))
        .collect();
    Ok(json!({
        "argv": argv, "cwd": cwd,
        "pin": {"path": executable, "sha256": fingerprint},
    }))
}

/// Check current policy and executable bytes on both sides of runner execution.
/// Never use the queue process's cached configuration as revocation authority.
pub(crate) fn revalidate(
    env: &Env,
    issue: &trk_core::model::Issue,
    accepted: &trk_core::waits::AcceptedWait,
    gate: &GatedWait,
) -> Result<()> {
    check_pins(env, issue, accepted, gate, true)
}

pub(crate) fn check_pins(
    env: &Env,
    issue: &trk_core::model::Issue,
    accepted: &trk_core::waits::AcceptedWait,
    gate: &GatedWait,
    materialize: bool,
) -> Result<()> {
    let context = &gate.context;
    let repo = accepted.repository.as_ref();
    if context["issue"] != issue.id
        || issue.repository_id.as_ref() != repo.map(|r| &r.id)
        || context["repository_id"].as_str() != issue.repository_id.as_deref()
    {
        return Err(admission_error(
            "accepted issue or repository identity changed",
        ));
    }
    let mut fresh = match repo {
        Some(repo) => {
            repo.checkout.check_metadata()?;
            env.for_repository(&repo.checkout)?
        }
        None => env.reload()?,
    };
    let requirements = accepted
        .obligations
        .get("requirements")
        .map(trk_core::config_v2::gates::GateRequirements::deserialize)
        .transpose()
        .map_err(admission_error)?;
    let plan = &accepted.obligations["selected_plan"];
    if requirements.is_none() {
        resolve_prior_catalog(&mut fresh, &PreLockResources)?;
    } else if uses_standard_300(plan) {
        resolve_prior_catalog(&mut fresh, &Standard300Resources)?;
    }
    let workspace = if gate.purpose == trk_core::waits::GatePurpose::Completion
        || requirements.as_ref().is_some_and(|r| r.needs("worktree"))
    {
        let path = Path::new(
            context["worktree"]
                .as_str()
                .ok_or_else(|| admission_error("missing accepted issue worktree"))?,
        );
        let repo = repo.ok_or_else(|| admission_error("missing accepted repository"))?;
        if context["worktree_identity"] != trk_core::repository::file_identity(path)?
            || context["repository"] != repo.checkout.git_common_dir
            || context["primary_worktree"] != repo.checkout.primary_root
            || context["git_identity"] != repo.checkout.git_identity
        {
            return Err(admission_error("accepted landing checkout changed"));
        }
        workspace(
            Some(&repo.checkout.git_common_dir),
            Some(path),
            context["base"].as_str().map(str::to_owned),
            context["branch"].as_str().unwrap_or_default(),
        )
    } else {
        GateWorkspace {
            repository: repo.map(|r| r.checkout.git_common_dir.clone()),
            base: context["base"].as_str().map(str::to_owned),
            ..Default::default()
        }
    };
    // Reload the selected catalog only to detect revocation. Never reconstruct
    // a wait from today's claim, route, worktree defaults or launch history.
    let discovery = if plan.is_null() {
        // Unmanaged waits have no launch provenance. Only an eligible gate
        // with an exact matching fingerprint can pass the checks below.
        let issue_type = accepted.obligations["issue_type"].as_str();
        let current = discover_type(&fresh, &issue.id, issue_type, &workspace)?;
        if requirements.is_some()
            && current.select(&gate.gate).is_ok_and(|selected| {
                selected.definition_fingerprint != gate.definition_fingerprint
            })
        {
            resolve_prior_catalog(&mut fresh, &Standard300Resources)?;
            discover_type(&fresh, &issue.id, issue_type, &workspace)?
        } else {
            current
        }
    } else {
        discover_plan(
            &fresh,
            &issue.id,
            plan,
            recorded_workflow(&fresh, plan),
            &workspace,
        )?
    };
    if context["workflow"] != discovery.workflow
        || context["landing"].as_str() != discovery.landing.as_deref()
    {
        return Err(admission_error("accepted workflow or landing changed"));
    }
    let selected = discovery.select(&gate.gate).map_err(admission_error)?;
    if selected.definition_fingerprint != gate.definition_fingerprint
        || requirements
            .as_ref()
            .is_some_and(|r| r != &selected.requirements)
    {
        return Err(admission_error(
            "accepted gate definition changed or was revoked",
        ));
    }
    let definition = gate_definition(&fresh, selected)?;
    if pin_handler(
        definition,
        selected,
        &env.loc.home.checks_dir().join("artifacts"),
        materialize,
    )? != gate.handler
    {
        return Err(admission_error(
            "accepted gate executable or execution policy changed",
        ));
    }
    if let Some(execution) = &selected.execution
        && gate.context.get("execution") != Some(&serde_json::to_value(execution)?)
    {
        return Err(admission_error("accepted gate execution context changed"));
    }
    Ok(())
}

fn github_repository(url: &str) -> Option<(String, String)> {
    let (host, repository) = if let Some(remote) = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("ssh://git@"))
    {
        remote.split_once('/')?
    } else {
        url.strip_prefix("git@")?.split_once(':')?
    };
    if host.len() > 253
        || !host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && label
                    .as_bytes()
                    .first()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .as_bytes()
                    .last()
                    .is_some_and(u8::is_ascii_alphanumeric)
                && label
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
    {
        return None;
    }
    let repository = repository
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(repository.trim_end_matches('/'));
    let (owner, name) = repository.split_once('/')?;
    if owner.is_empty()
        || name.is_empty()
        || matches!(owner, "." | "..")
        || matches!(name, "." | "..")
        || name.contains('/')
        || !repository
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/-._".contains(&c))
    {
        return None;
    }
    Some((host.to_ascii_lowercase(), repository.to_owned()))
}

/// Inspect only the actual issue worktree's metadata. Never run Git, handlers,
/// credential probes, or substitute the primary checkout for a missing worktree.
fn workspace(
    expected_common: Option<&str>,
    worktree: Option<&Path>,
    base: Option<String>,
    expected_branch: &str,
) -> GateWorkspace {
    let mut inspected = inspect_workspace(expected_common, worktree, base.clone(), expected_branch);
    // Repository-only gates do not require a materialized issue worktree.
    if inspected.repository.is_none() {
        inspected.repository = expected_common.map(str::to_owned);
        if expected_common.is_some() {
            inspected.base = base;
        }
    }
    inspected
}

fn inspect_workspace(
    expected_common: Option<&str>,
    worktree: Option<&Path>,
    base: Option<String>,
    expected_branch: &str,
) -> GateWorkspace {
    let (Some(worktree), Some(expected_common)) = (worktree, expected_common) else {
        return GateWorkspace::default();
    };
    let marker = worktree.join(".git");
    let gitdir = if marker.is_dir() {
        marker
    } else {
        let Ok(contents) = std::fs::read_to_string(&marker) else {
            return GateWorkspace::default();
        };
        let Some(path) = contents.trim().strip_prefix("gitdir: ") else {
            return GateWorkspace::default();
        };
        worktree.join(path)
    };
    let Ok(head) = std::fs::read_to_string(gitdir.join("HEAD")) else {
        return GateWorkspace::default();
    };
    let branch = head
        .trim()
        .strip_prefix("ref: refs/heads/")
        .map(str::to_owned);
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .map(|path| gitdir.join(path.trim()))
        .unwrap_or(gitdir);
    let base = base.or_else(|| {
        std::fs::read_to_string(common.join("refs/remotes/origin/HEAD"))
            .ok()
            .and_then(|head| {
                head.trim()
                    .strip_prefix("ref: refs/remotes/origin/")
                    .map(str::to_owned)
            })
            .or_else(|| {
                std::fs::read_to_string(common.join("HEAD"))
                    .ok()
                    .and_then(|head| {
                        head.trim()
                            .strip_prefix("ref: refs/heads/")
                            .map(str::to_owned)
                    })
            })
    });
    let repository = std::fs::canonicalize(common)
        .ok()
        .map(|path| path.to_string_lossy().into_owned());
    let issue_worktree = branch.as_deref() == Some(expected_branch)
        && repository.as_deref() == Some(expected_common)
        && worktree.join(".git").is_file();
    GateWorkspace {
        issue_worktree,
        branch,
        base,
        repository,
    }
}
