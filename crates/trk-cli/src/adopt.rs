//! Human-only local maintenance. Git and provider I/O never hold a tracker transaction.
mod workspace;

use std::fs::File;
use std::path::{Path, PathBuf};

use clap::Args;
use clap_complete::engine::ArgValueCompleter;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::adoption::{AdoptionPreparation, WorkBinding};
use trk_core::config_v2::gate_discovery::{self, GateWorkspace};
use trk_core::config_v2::gates::GatePurpose;
use trk_core::config_v2::{Deliverable, Workspace};
use trk_core::error::bad_args;
use trk_core::model::ActorId;
use trk_core::repository::{Repository, file_identity};
use trk_core::view::With;
use trk_core::{Code, Error, Result, Store};

use crate::env::Env;
use crate::gates;
use crate::render::Out;

#[derive(Args)]
#[group(skip)]
#[command(group(clap::ArgGroup::new("selection").required(true).args(["target", "branch", "abandon_preparation"])))]
pub(crate) struct AdoptArgs {
    /// Exact issue ID
    #[arg(add = ArgValueCompleter::new(crate::completion::issue_ids))]
    issue: String,
    /// Reference understood by the selected landing's read-only resolver
    #[arg(long, alias = "pr", conflicts_with = "base")]
    target: Option<String>,
    /// Existing local branch in the issue's repository
    #[arg(long, requires = "base")]
    branch: Option<String>,
    /// Destination branch; must match the selected workflow's base
    #[arg(long, requires = "branch")]
    base: Option<String>,
    /// Prepare a fresh path only after the published checkout is gone and unregistered
    #[arg(long)]
    reprepare: bool,
    /// Release an interrupted preparation without deleting files or changing the binding
    #[arg(long, value_name = "BRANCH", conflicts_with_all = ["base", "reprepare"])]
    abandon_preparation: Option<String>,
    /// Inspect without changing the journal, workspaces or binding
    #[arg(long)]
    dry_run: bool,
}

fn refusal(reason: &str, message: impl Into<String>) -> Error {
    Error::new(Code::InvalidState, message)
        .with_detail("reason", reason)
        .with_hint("inspect the selected checkout and landing policy, then preview adoption again")
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Reference(&'a str),
    Branch(&'a str, &'a str),
}

fn policy_error(error: impl std::fmt::Display) -> Error {
    refusal(
        "INCOMPATIBLE_POLICY",
        format!("adoption requires an issue worktree and a compatible branch landing: {error}"),
    )
}

/// Project the effective landing against the intended workspace, not the current
/// (possibly absent) checkout. This projection grants no gate admission.
fn resolve(
    env: &Env,
    issue: &Value,
    repo: &Repository,
    source: Source<'_>,
    worktree: &Path,
    expected: Option<&WorkBinding>,
    delivered: bool,
) -> Result<(WorkBinding, gate_discovery::GateDiscovery)> {
    let catalog = &env.schema2.catalog;
    let (active, _) = catalog
        .select_type(issue["type"].as_str())
        .map_err(policy_error)?;
    let workflow = &active.route.value.workflow;
    let definition = catalog
        .resources
        .workflows
        .get(&workflow.identity)
        .ok_or_else(|| policy_error("missing workflow"))?;
    if !matches!(
        definition.workspace.as_ref().map(|f| f.value),
        Some(Workspace::IssueWorktree)
    ) || !matches!(
        definition.deliverable.as_ref().map(|f| f.value),
        Some(Deliverable::Branch)
    ) {
        return Err(policy_error("this workflow does not deliver a branch"));
    }
    let landing = &catalog
        .bindings
        .get(&workflow.identity)
        .ok_or_else(|| policy_error("no selected landing"))?
        .value
        .landing;
    let primary = Path::new(&repo.checkout.primary_root);
    let base = env.base();
    let id = issue["id"]
        .as_str()
        .ok_or_else(|| bad_args("missing issue ID"))?;
    let mut discovery = gate_discovery::discover(
        catalog,
        id,
        workflow,
        Some(landing),
        &GateWorkspace {
            issue_worktree: true,
            repository: Some(repo.checkout.git_common_dir.clone()),
            branch: Some(String::new()),
            base: Some(base.clone()),
        },
    )
    .map_err(policy_error)?;
    let gate = discovery
        .gates
        .last()
        .filter(|g| g.purpose == GatePurpose::Completion)
        .ok_or_else(|| policy_error("no branch completion gate"))?;
    if let Some(reason) = &gate.disabled_reason {
        return Err(policy_error(reason));
    }
    let (reference, local) = match source {
        Source::Reference(reference) => (Some(reference), None),
        Source::Branch(branch, destination) => {
            if destination != base {
                return Err(refusal(
                    "BASE_MISMATCH",
                    format!("expected selected base {base}, received {destination}"),
                ));
            }
            (None, Some(branch))
        }
    };
    if expected.is_some_and(|binding| binding.policy != gate.definition_fingerprint) {
        return Err(policy_error("the adopted landing policy has changed"));
    }
    let policy = gate.definition_fingerprint.clone();
    let resolved = gates::resolver::adopt(
        env,
        gate,
        json!({
            "issue":id, "repository_id":repo.id, "primary_worktree":primary, "worktree":worktree,
            "base":base, "branch":local, "reference":reference, "work_binding":expected,
            "delivered":delivered
        }),
    )?;
    if local.is_some_and(|requested| requested != resolved.branch)
        || resolved.target.is_some() != reference.is_some()
        || resolved.head_oid.is_some() != reference.is_some()
    {
        return Err(policy_error("resolver changed source kind or branch"));
    }
    if let Some(target) = &resolved.target {
        discovery
            .apply_bound_defaults(&target.inputs)
            .map_err(policy_error)?;
    }
    let branch = resolved.branch;
    let destination = resolved.base;
    if destination != base || base == branch || base.is_empty() {
        return Err(refusal("BASE_MISMATCH", format!("expected a source distinct from the selected base {base}; received {branch} → {destination}"))
            .with_detail("expected_base", base).with_detail("actual_base", destination));
    }
    if crate::env::git(
        primary,
        &[
            "rev-parse",
            "--verify",
            &format!("refs/heads/{base}^{{commit}}"),
        ],
    )
    .is_none()
    {
        return Err(refusal(
            "BASE_UNAVAILABLE",
            format!("cannot resolve selected local base {base}"),
        ));
    }
    let previous_revision = issue["work_binding"]["revision"].as_i64();
    let binding = WorkBinding {
        revision: previous_revision.unwrap_or_default() + 1,
        previous_revision,
        actor: String::new(),
        at: String::new(),
        repository_id: repo.id.clone(),
        git_identity: repo.checkout.git_identity.clone(),
        workflow: discovery.workflow.clone(),
        landing: discovery
            .landing
            .clone()
            .ok_or_else(|| policy_error("missing landing"))?,
        policy,
        resolver_digest: resolved.digest,
        provider: resolved.provider,
        source_repository: resolved.source_repository,
        destination_repository: resolved.destination_repository,
        branch,
        base,
        observed_head: resolved.head_oid.unwrap_or_default(),
        target: resolved.target,
        worktree: String::new(),
        worktree_identity: String::new(),
    };
    Ok((binding, discovery))
}

fn target_path(default: &Path, branch: &str, replacement: Option<i64>) -> Result<PathBuf> {
    let name = default
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| bad_args("invalid issue worktree path"))?;
    let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(branch.as_bytes()));
    Ok(default.with_file_name(match replacement {
        Some(revision) => format!("{name}.adopt-{digest}.r{revision}"),
        None => format!("{name}.adopt-{digest}"),
    }))
}

// Labels and observed state can change without transferring target authority.
fn same_target_identity(a: &WorkBinding, b: &WorkBinding) -> bool {
    a.provider == b.provider
        && a.source_repository == b.source_repository
        && a.destination_repository == b.destination_repository
        && match (&a.target, &b.target) {
            (Some(a), Some(b)) => {
                a.id == b.id && a.reference == b.reference && a.inputs == b.inputs
            }
            (None, None) => true,
            _ => false,
        }
}

fn same_target(a: &WorkBinding, b: &WorkBinding) -> bool {
    a.repository_id == b.repository_id
        && a.git_identity == b.git_identity
        && a.workflow == b.workflow
        && a.landing == b.landing
        && a.policy == b.policy
        && a.resolver_digest == b.resolver_digest
        && a.branch == b.branch
        && a.base == b.base
        && same_target_identity(a, b)
}

#[derive(Clone, Copy)]
enum CheckoutCheck<'a> {
    Prepare,
    Resume,
    Delivered(&'a str),
}

fn verify_checkout(
    env: &Env,
    issue: &Value,
    repo: &Repository,
    binding: &WorkBinding,
    check: CheckoutCheck<'_>,
) -> Result<String> {
    let id = issue["id"]
        .as_str()
        .ok_or_else(|| bad_args("missing issue ID"))?;
    let path = Path::new(&binding.worktree);
    repo.checkout.require_available()?;
    let identity = file_identity(path).map_err(|e| {
        refusal(
            "WORKTREE_MISSING",
            format!("cannot inspect adopted path {}: {e}", path.display()),
        )
    })?;
    if !binding.worktree_identity.is_empty() && identity != binding.worktree_identity {
        return Err(refusal(
            "WORKTREE_CHANGED",
            "adopted worktree was replaced; refusing to borrow it",
        ));
    }
    let source = binding
        .target
        .as_ref()
        .map_or(Source::Branch(&binding.branch, &binding.base), |target| {
            Source::Reference(&target.reference)
        });
    let (observed, _) = resolve(
        env,
        issue,
        repo,
        source,
        path,
        Some(binding),
        matches!(check, CheckoutCheck::Delivered(_)),
    )?;
    if !same_target(binding, &observed) {
        return Err(refusal(
            "BINDING_CHANGED",
            "workflow, resolver, origin or delivery target changed",
        ));
    }
    let primary = Path::new(&repo.checkout.primary_root);
    let head = match check {
        CheckoutCheck::Prepare => {
            let plan = workspace::plan(
                primary,
                path,
                &binding.branch,
                observed
                    .target
                    .as_ref()
                    .map(|_| observed.observed_head.as_str()),
                true,
                id,
            )?;
            if plan.action != "reuse" {
                return Err(refusal("WORKTREE_CHANGED", "prepared worktree is missing"));
            }
            plan.head
        }
        CheckoutCheck::Resume => {
            workspace::recheck(primary, path, &binding.branch, id, None, false)?
        }
        CheckoutCheck::Delivered(expected) => {
            workspace::recheck(primary, path, &binding.branch, id, Some(expected), false)?
        }
    };
    if file_identity(path)? != identity {
        return Err(refusal(
            "WORKTREE_CHANGED",
            "prepared worktree is no longer usable",
        ));
    }
    Ok(head)
}

pub(crate) fn validate_launch(
    env: &Env,
    issue: &Value,
    binding: &WorkBinding,
    replacement: bool,
    delivered: Option<crate::check::Delivery<'_>>,
) -> Result<String> {
    let repo: Repository = serde_json::from_value(issue["repository"].clone())?;
    let check = if let Some(delivery) = delivered {
        let changed = || refusal("BINDING_CHANGED", "delivery does not identify this binding");
        if delivery.context["work_binding"] != issue["work_binding"] {
            return Err(changed());
        }
        CheckoutCheck::Delivered(delivery.checkout_head().ok_or_else(changed)?)
    } else if replacement {
        CheckoutCheck::Resume
    } else {
        CheckoutCheck::Prepare
    };
    verify_checkout(env, issue, &repo, binding, check)
}

/// Check the local inputs to the completed resolution immediately before
/// reservation. Do not repeat provider calls or discard unfinished local work.
pub(crate) fn recheck_launch(
    env: &Env,
    repo: &Repository,
    discovery: &gate_discovery::GateDiscovery,
    binding: &WorkBinding,
    head: &str,
    replacement: bool,
) -> Result<()> {
    let path = Path::new(&binding.worktree);
    let gate = discovery
        .gates
        .iter()
        .find(|gate| {
            gate.purpose == GatePurpose::Completion && gate.definition_fingerprint == binding.policy
        })
        .ok_or_else(|| policy_error("the adopted landing policy has changed"))?;
    if file_identity(path)? != binding.worktree_identity {
        return Err(refusal("WORKTREE_CHANGED", "adopted worktree was replaced"));
    }
    workspace::recheck(
        Path::new(&repo.checkout.primary_root),
        path,
        &binding.branch,
        &discovery.issue,
        Some(head),
        !replacement,
    )?;
    gates::resolver::recheck_pin(env, gate, binding.resolver_digest.as_deref())
}

fn apply_lock(env: &Env) -> Result<File> {
    if ActorId::parse(env.actor()?)?.is_agent()
        || env.invocation()?.authority.is_some()
        || std::env::var("TRK_ACTOR").is_ok_and(|actor| actor.starts_with("agent:"))
    {
        return Err(Error::new(
            Code::NotPermitted,
            "only a human outside a managed run can apply adoption",
        )
        .with_hint("agents may inspect with --dry-run"));
    }
    let lock = File::open(&env.loc.home.dir)?;
    lock.try_lock().map_err(|e| {
        Error::new(
            Code::Busy,
            format!("another adoption or maintenance operation holds this installation: {e}"),
        )
    })?;
    Ok(lock)
}

fn abandon(env: &Env, store: &mut Store, id: &str, branch: &str, dry_run: bool) -> Result<Out> {
    let (preparation, current) = if dry_run {
        store.read(env.actor.as_deref(), |c| {
            Ok((c.inactive_preparation(id, branch)?, c.work_binding(id)?))
        })?
    } else {
        store.write(env.actor()?, false, |c| {
            Ok((c.abandon_preparation(id, branch)?, c.work_binding(id)?))
        })?
    };
    let action = if dry_run {
        "Would abandon"
    } else {
        "Abandoned"
    };
    Ok(Out::Text(
        format!(
            "{action} preparation for {id} on {branch} at {}. Checkouts and published binding unchanged.",
            preparation.worktree
        ),
        json!({"issue":id, "dry_run":dry_run, "applied":!dry_run, "action":"abandon_preparation",
               "preparation":preparation, "current_binding":current}),
    ))
}

pub(crate) fn run(env: &Env, args: &AdoptArgs) -> Result<Out> {
    let id = args.issue.as_str();
    let _lock = (!args.dry_run).then(|| apply_lock(env)).transpose()?;
    let (_snapshot, mut store) = if args.dry_run {
        let (dir, store) = env.snapshot_store()?;
        (Some(dir), store)
    } else {
        crate::commands::show_snapshot::check_upgrade(&env.loc.home.db)?;
        (None, env.store()?)
    };
    if let Some(branch) = &args.abandon_preparation {
        return abandon(env, &mut store, id, branch, args.dry_run);
    }
    let source = match (&args.target, &args.branch, &args.base) {
        (Some(reference), None, None) => Source::Reference(reference),
        (None, Some(branch), Some(base)) => Source::Branch(branch, base),
        _ => return Err(bad_args("choose --target REF or --branch NAME --base NAME")),
    };
    let (revision, issue, previous) = store.read(env.actor.as_deref(), |c| {
        let revision = c.adoption_revision(id)?;
        Ok((revision, c.show(id, With::default())?, c.work_binding(id)?))
    })?;
    let repo: Repository = serde_json::from_value(issue["repository"].clone())?;
    repo.checkout.require_available()?;
    let selected = env.for_repository(&repo.checkout)?;
    let primary = Path::new(&repo.checkout.primary_root);
    let default = selected
        .loc
        .issue_worktree(&selected.schema2, id, Some(&repo.id))?;
    let path = previous
        .as_ref()
        .map_or(default.as_path(), |b| Path::new(&b.worktree));
    // The outgoing checkout is informational. The destination is checked strictly below.
    let current = workspace::inspect(primary, path, id).unwrap_or_else(|error| {
        json!({"path":path, "exists":null, "branch":null, "head":null, "clean":null, "error":error.to_json()})
    });
    let result = adopt(
        &selected,
        &mut store,
        &issue,
        &repo,
        revision,
        previous.as_ref(),
        &default,
        source,
        args,
        &current,
    );
    result.map_err(|e| {
        e.with_issue(id)
            .with_detail("current_workspace", current)
            .with_detail("current_binding", json!(previous))
    })
}

fn destination(
    primary: &Path,
    default: &Path,
    binding: &WorkBinding,
    published: Option<&WorkBinding>,
    preparation: Option<&AdoptionPreparation>,
    reprepare: bool,
) -> Result<PathBuf> {
    if published.is_some_and(|old| old.target.is_some() && !same_target_identity(old, binding)) {
        return Err(refusal(
            "TARGET_IDENTITY_MISMATCH",
            "cannot drop or replace the existing delivery target on this branch",
        ));
    }
    let pending = preparation.map(|p| Path::new(&p.worktree));
    if let Some(old) = published {
        let path = Path::new(&old.worktree);
        if let Some(pending) = pending {
            let replacing = pending != path;
            if replacing != reprepare {
                return Err(refusal(
                    "PREPARATION_CONFLICT",
                    format!(
                        "a different preparation is pending at {}",
                        pending.display()
                    ),
                )
                .with_hint("repeat the original command or inspect --abandon-preparation BRANCH"));
            }
        }
        if reprepare {
            workspace::require_removed(primary, path)?;
        } else if file_identity(path).as_ref().ok() == Some(&old.worktree_identity) {
            return Ok(path.to_owned());
        } else {
            return Err(refusal(
                "WORKTREE_CHANGED",
                format!(
                    "recorded adoption workspace is missing or replaced: {}",
                    path.display()
                ),
            )
            .with_hint(
                "inspect the checkout; only if gone and unregistered, preview with --reprepare",
            ));
        }
    } else if reprepare {
        return Err(bad_args(
            "--reprepare requires a published checkout for this branch",
        ));
    }
    match pending {
        Some(path) => Ok(path.to_owned()),
        None => target_path(
            default,
            &binding.branch,
            reprepare.then_some(binding.revision),
        ),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one read snapshot and its selected repository and workspace"
)]
fn adopt(
    env: &Env,
    store: &mut Store,
    issue: &Value,
    repo: &Repository,
    revision: i64,
    previous: Option<&WorkBinding>,
    default: &Path,
    source: Source<'_>,
    args: &AdoptArgs,
    current: &Value,
) -> Result<Out> {
    let id = issue["id"]
        .as_str()
        .ok_or_else(|| bad_args("missing issue ID"))?;
    let primary = Path::new(&repo.checkout.primary_root);
    let dry_run = args.dry_run;
    let (mut binding, discovery) = resolve(env, issue, repo, source, primary, None, false)?;
    let (published, preparation) = store.read(env.actor.as_deref(), |c| {
        c.adoption_workspace(id, &repo.id, &binding.branch)
    })?;
    let target = destination(
        primary,
        default,
        &binding,
        published.as_ref(),
        preparation.as_ref(),
        args.reprepare,
    )?;
    let recovery = preparation.is_some();
    let reuse = published.as_ref().filter(|_| !args.reprepare);
    let plan = workspace::plan(
        primary,
        &target,
        &binding.branch,
        binding
            .target
            .as_ref()
            .map(|_| binding.observed_head.as_str()),
        recovery || reuse.is_some(),
        id,
    )?;
    target
        .to_str()
        .ok_or_else(|| bad_args("workspace path must be UTF-8"))?
        .clone_into(&mut binding.worktree);
    binding.observed_head.clone_from(&plan.head);
    if plan.action == "reuse" {
        binding.worktree_identity = file_identity(&target)?;
    }
    if reuse.is_some_and(|old| old.worktree_identity != binding.worktree_identity) {
        return Err(refusal(
            "WORKTREE_CHANGED",
            "published checkout changed during inspection",
        ));
    }
    gates::check_adoption_size(env, &issue["repository"], &discovery, &binding)
        .map_err(policy_error)?;
    let verify = |binding: &WorkBinding| -> Result<()> {
        if verify_checkout(&env.reload()?, issue, repo, binding, CheckoutCheck::Prepare)?
            != plan.head
        {
            return Err(refusal(
                "HEAD_CHANGED",
                "source head changed during adoption",
            ));
        }
        if let Some(old) = published.as_ref().filter(|_| args.reprepare) {
            workspace::require_removed(primary, Path::new(&old.worktree))?;
        }
        Ok(())
    };
    let unchanged = previous.filter(|old| {
        same_target(old, &binding)
            && old.worktree == binding.worktree
            && old.worktree_identity == binding.worktree_identity
    });
    if dry_run || unchanged.is_some() {
        store.read(env.actor.as_deref(), |c| {
            c.check_adoption_workspace(id, &target)
        })?;
        if plan.action == "reuse" {
            verify(&binding)?;
        }
    }
    if !dry_run && unchanged.is_none() {
        let actor = env.actor()?;
        store.write(actor, false, |c| c.begin_adoption(id, revision, &binding))?;
        let mut publish = || -> Result<()> {
            workspace::prepare(primary, &target, &binding.branch, &plan, id)?;
            if binding.worktree_identity.is_empty() {
                binding.worktree_identity = file_identity(&target)?;
            }
            verify(&binding)?;
            store.write(actor, false, |c| {
                c.publish_adoption(id, revision, &mut binding)
            })
        };
        publish().map_err(|e| Error::new(e.code(),format!("{e}; previous binding retained. Inspect possible preparation at {}",target.display()))
            .with_detail("preparation", json!({"worktree":target,"branch":binding.branch,"observed_head":plan.head}))
            .with_detail("cause",e.to_json()).with_hint("preserve the checkout; preview and repeat the same adoption to recover, or inspect --abandon-preparation BRANCH"))?;
    }
    Ok(report(
        args,
        current,
        previous,
        unchanged.unwrap_or(&binding),
        &plan,
        unchanged.is_some(),
        recovery,
    ))
}

fn report(
    args: &AdoptArgs,
    current: &Value,
    previous: Option<&WorkBinding>,
    binding: &WorkBinding,
    plan: &workspace::Plan,
    unchanged: bool,
    recovery: bool,
) -> Out {
    let id = &args.issue;
    let dry_run = args.dry_run;
    let mut proposed = json!(binding);
    if dry_run && !unchanged {
        proposed["actor"] = Value::Null;
        proposed["at"] = Value::Null;
        if binding.worktree_identity.is_empty() {
            proposed["worktree_identity"] = Value::Null;
        }
    }
    let action = if unchanged { "unchanged" } else { &plan.action };
    let status = if dry_run {
        "Preview adoption"
    } else {
        "Adopted work"
    };
    let target = binding.target.as_ref().map_or_else(
        || "none".to_owned(),
        |t| format!("{} {} — {}", t.label, t.reference, t.state),
    );
    let clean = match current["clean"].as_bool() {
        Some(true) => "clean",
        Some(false) => "dirty; preserved",
        None => current["error"]["message"].as_str().unwrap_or("absent"),
    };
    let warnings = [
        "Preserve previous workspaces and history.",
        "Future runs and gates use this binding. Verify afresh before delivery; no historical evidence is transferred.",
        "No claim, launch, queue, push, provider mutation, review or merge authority is granted.",
    ];
    let text = format!(
        "{status} for {id}\nCurrent workspace: {} · {} @ {} ({clean})\n{}: {} → {} · {}\nTarget: {target}\nWorkspace ({action}): {}\nBinding revision: {} · {} / {}\n{}",
        current["path"].as_str().unwrap_or_default(),
        current["branch"].as_str().unwrap_or("none"),
        current["head"].as_str().unwrap_or("none"),
        binding.destination_repository,
        binding.branch,
        binding.base,
        plan.head,
        binding.worktree,
        binding.revision,
        binding.workflow,
        binding.landing,
        warnings.join("\n")
    );
    Out::Text(
        text,
        json!({"issue":id,"dry_run":dry_run,"current_binding":previous,"current_workspace":current,
        "action":action,"binding":proposed,"observed_head":plan.head,"warnings":warnings,
        "fresh_verification_required":true,"applied":!dry_run && !unchanged,"recovery":recovery,"reprepare":args.reprepare}),
    )
}
