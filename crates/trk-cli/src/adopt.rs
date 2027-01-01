//! Human-only local maintenance. Git and provider I/O never hold a tracker transaction.
mod workspace;

use std::fs::File;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use trk_core::adoption::WorkBinding;
use trk_core::config_v2::gate_discovery::{self, GateWorkspace};
use trk_core::config_v2::gates::GatePurpose;
use trk_core::config_v2::{Deliverable, LandingKind, Workspace};
use trk_core::error::bad_args;
use trk_core::model::ActorId;
use trk_core::repository::{Repository, file_identity};
use trk_core::view::With;
use trk_core::{Code, Error, Result, Store};

use crate::env::Env;
use crate::gates;
use crate::render::Out;

fn refusal(reason: &str, message: impl Into<String>) -> Error {
    Error::new(Code::InvalidState, message)
        .with_detail("reason", reason)
        .with_hint("inspect the selected checkout and landing policy, then preview adoption again")
}

#[derive(Clone, Copy)]
enum Source<'a> {
    Pr(&'a str),
    Branch(&'a str, &'a str),
}

fn pr_number(url: &str, provider: &Value) -> Result<i64> {
    let host = provider["host"].as_str().ok_or_else(|| {
        refusal(
            "PR_POLICY",
            "the selected landing does not authorize GitHub PRs",
        )
    })?;
    let repo = provider["repository"]
        .as_str()
        .ok_or_else(|| refusal("PR_POLICY", "missing trusted destination repository"))?;
    let prefix = format!("https://{host}/{repo}/pull/");
    let number = url
        .strip_suffix('/')
        .unwrap_or(url)
        .strip_prefix(&prefix)
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()) && !s.starts_with('0'))
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|n| *n > 0);
    number.ok_or_else(|| {
        refusal(
            "PR_REPOSITORY_MISMATCH",
            format!("expected a PR URL of the form {prefix}NUMBER"),
        )
    })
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
) -> Result<WorkBinding> {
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
    let kind = catalog
        .resources
        .landings
        .get(&landing.identity)
        .and_then(|l| l.kind.as_ref())
        .map(|k| k.value);
    let primary = Path::new(&repo.checkout.primary_root);
    let base = env.base();
    let id = issue["id"]
        .as_str()
        .ok_or_else(|| bad_args("missing issue ID"))?;
    let discovery = gate_discovery::discover(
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
    let provider = gates::provider(primary, worktree, gate)?;
    match kind {
        Some(LandingKind::GithubPr)
            if !provider.is_null() && gate.parameters.keys().any(|key| key.as_str() == "pr") => {}
        Some(LandingKind::LocalMerge)
            if provider.is_null() && matches!(source, Source::Branch(..)) => {}
        _ => {
            return Err(policy_error(
                "source is not compatible with the selected delivery gate",
            ));
        }
    }
    if provider["repository"] != provider["head_repository"] {
        return Err(refusal(
            "FORK_NOT_ALLOWED",
            "adoption does not grant authority to a fork",
        ));
    }
    let (branch, destination, pr, head) = match source {
        Source::Branch(branch, base) => (branch.to_owned(), base.to_owned(), None, String::new()),
        Source::Pr(url) => {
            let observed = gates::github_pr(&provider, pr_number(url, &provider)?)?;
            if observed.state != "OPEN" {
                return Err(refusal(
                    "PR_NOT_OPEN",
                    format!(
                        "PR is {}; only open PRs can be adopted. No replacement is authorized",
                        observed.state
                    ),
                )
                .with_detail("state", observed.state)
                .with_detail("pr", json!(observed.pr)));
            }
            (
                observed.branch,
                observed.base,
                Some(observed.pr),
                observed.head,
            )
        }
    };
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
    Ok(WorkBinding {
        revision: previous_revision.unwrap_or_default() + 1,
        previous_revision,
        actor: String::new(),
        at: String::new(),
        repository_id: repo.id.clone(),
        git_identity: repo.checkout.git_identity.clone(),
        workflow: discovery.workflow,
        landing: discovery
            .landing
            .ok_or_else(|| policy_error("missing landing"))?,
        policy: gate.definition_fingerprint.clone(),
        host: provider["host"].as_str().map(str::to_owned),
        source_repository: provider["head_repository"]
            .as_str()
            .unwrap_or(&repo.id)
            .to_owned(),
        destination_repository: provider["repository"]
            .as_str()
            .unwrap_or(&repo.id)
            .to_owned(),
        branch,
        base,
        observed_head: head,
        pr,
        worktree: String::new(),
        worktree_identity: String::new(),
    })
}

fn target_path(default: &Path, branch: &str) -> Result<PathBuf> {
    let name = default
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| bad_args("invalid issue worktree path"))?;
    Ok(default.with_file_name(format!(
        "{name}.adopt-{}",
        data_encoding::HEXLOWER.encode(&Sha256::digest(branch.as_bytes()))
    )))
}

fn same_target(a: &WorkBinding, b: &WorkBinding) -> bool {
    a.repository_id == b.repository_id
        && a.git_identity == b.git_identity
        && a.workflow == b.workflow
        && a.landing == b.landing
        && a.policy == b.policy
        && a.host == b.host
        && a.source_repository == b.source_repository
        && a.destination_repository == b.destination_repository
        && a.branch == b.branch
        && a.base == b.base
        && a.pr == b.pr
}

fn verify_checkout(
    env: &Env,
    issue: &Value,
    repo: &Repository,
    binding: &WorkBinding,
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
        .pr
        .as_ref()
        .map_or(Source::Branch(&binding.branch, &binding.base), |pr| {
            Source::Pr(&pr.url)
        });
    let observed = resolve(env, issue, repo, source, path)?;
    if !same_target(binding, &observed) {
        return Err(refusal(
            "BINDING_CHANGED",
            "workflow, origin or PR identity changed",
        ));
    }
    let plan = workspace::plan(
        Path::new(&repo.checkout.primary_root),
        path,
        &binding.branch,
        observed
            .pr
            .as_ref()
            .map(|_| observed.observed_head.as_str()),
        true,
        id,
    )?;
    if plan.action != "reuse" || file_identity(path)? != identity {
        return Err(refusal(
            "WORKTREE_CHANGED",
            "prepared worktree is no longer usable",
        ));
    }
    Ok(plan.head)
}

pub(crate) fn validate_launch(env: &Env, issue: &Value, binding: &WorkBinding) -> Result<()> {
    let repo: Repository = serde_json::from_value(issue["repository"].clone())?;
    // A subsequent pushed commit is not a new binding. Gate policy separately
    // decides whether a later provider head can satisfy an accepted revision.
    verify_checkout(env, issue, &repo, binding).map(drop)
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

pub(crate) fn run(
    env: &Env,
    id: &str,
    pr: Option<&str>,
    branch: Option<&str>,
    base: Option<&str>,
    dry_run: bool,
) -> Result<Out> {
    let source = match (pr, branch, base) {
        (Some(url), None, None) => Source::Pr(url),
        (None, Some(branch), Some(base)) => Source::Branch(branch, base),
        _ => return Err(bad_args("choose --pr URL or --branch NAME --base NAME")),
    };
    let _lock = (!dry_run).then(|| apply_lock(env)).transpose()?;
    let (_snapshot, mut store) = if dry_run {
        let (dir, store) = env.snapshot_store()?;
        (Some(dir), store)
    } else {
        (None, env.store()?)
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
    let current = workspace::inspect(primary, path, id)?;
    let result = adopt(
        &selected,
        &mut store,
        &issue,
        &repo,
        revision,
        previous.as_ref(),
        &default,
        source,
        dry_run,
        &current,
    );
    result.map_err(|e| {
        e.with_issue(id)
            .with_detail("current_workspace", current)
            .with_detail("current_binding", json!(previous))
    })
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
    dry_run: bool,
    current: &Value,
) -> Result<Out> {
    let id = issue["id"]
        .as_str()
        .ok_or_else(|| bad_args("missing issue ID"))?;
    let primary = Path::new(&repo.checkout.primary_root);
    let mut binding = resolve(env, issue, repo, source, primary)?;
    if previous
        .is_some_and(|old| old.branch == binding.branch && old.pr.is_some() && old.pr != binding.pr)
    {
        return Err(refusal(
            "PR_IDENTITY_MISMATCH",
            "cannot drop or replace the existing PR on this branch",
        ));
    }
    let saved = store.read(env.actor.as_deref(), |c| {
        c.adoption_workspace(id, &repo.id, &binding.branch)
    })?;
    let target = match &saved {
        Some((path, identity)) => {
            if let Some(expected) = identity
                && file_identity(Path::new(path)).as_ref().ok() != Some(expected)
            {
                return Err(refusal(
                    "WORKTREE_CHANGED",
                    format!("recorded adoption workspace is missing or replaced: {path}"),
                ));
            }
            PathBuf::from(path)
        }
        None => target_path(default, &binding.branch)?,
    };
    let plan = workspace::plan(
        primary,
        &target,
        &binding.branch,
        binding.pr.as_ref().map(|_| binding.observed_head.as_str()),
        saved.is_some(),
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
    let unchanged = previous.filter(|old| {
        same_target(old, &binding)
            && old.worktree == binding.worktree
            && old.worktree_identity == binding.worktree_identity
    });
    if let Some(old) = unchanged {
        binding.clone_from(old);
    } else if !dry_run {
        let actor = env.actor()?;
        store.write(actor, false, |c| c.begin_adoption(id, revision, &binding))?;
        let mut publish = || -> Result<()> {
            workspace::prepare(primary, &target, &binding.branch, &plan, id)?;
            if binding.worktree_identity.is_empty() {
                binding.worktree_identity = file_identity(&target)?;
            }
            let fresh = env.reload()?;
            if verify_checkout(&fresh, issue, repo, &binding)? != plan.head {
                return Err(refusal(
                    "HEAD_CHANGED",
                    "source head changed during adoption",
                ));
            }
            store.write(actor, false, |c| {
                c.publish_adoption(id, revision, &mut binding)
            })
        };
        publish().map_err(|e| Error::new(e.code(),format!("{e}; previous binding retained. Inspect possible preparation at {}",target.display()))
            .with_detail("preparation", json!({"worktree":target,"branch":binding.branch,"observed_head":plan.head}))
            .with_detail("cause",e.to_json()).with_hint("preserve the checkout; preview and repeat the same adoption to recover a clean preparation"))?;
    }
    let mut proposed = json!(binding);
    if dry_run && unchanged.is_none() {
        proposed["actor"] = Value::Null;
        proposed["at"] = Value::Null;
        if binding.worktree_identity.is_empty() {
            proposed["worktree_identity"] = Value::Null;
        }
    }
    let action = if unchanged.is_some() {
        "unchanged"
    } else {
        &plan.action
    };
    let status = if dry_run {
        "Preview adoption"
    } else {
        "Adopted work"
    };
    let state = binding.pr.as_ref().map(|_| "OPEN");
    let pr = binding
        .pr
        .as_ref()
        .map_or_else(|| "none".to_owned(), |p| format!("{} — OPEN", p.url));
    let clean = match current["clean"].as_bool() {
        Some(true) => "clean",
        Some(false) => "dirty; preserved",
        None => "absent",
    };
    let warnings = [
        "Preserve previous workspaces and history.",
        "Future runs and gates use this binding. Verify afresh before delivery; no historical evidence is transferred.",
        "No claim, launch, queue, push, PR mutation, review or merge authority is granted.",
    ];
    let text = format!(
        "{status} for {id}\nCurrent workspace: {} · {} @ {} ({clean})\n{}: {} → {} · {}\nPR: {pr}\nWorkspace ({action}): {}\nBinding revision: {} · {} / {}\n{}",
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
    Ok(Out::Text(
        text,
        json!({"issue":id,"dry_run":dry_run,"current_binding":previous,"current_workspace":current,
        "action":action,"binding":proposed,"pr_state":state,"observed_head":plan.head,"warnings":warnings,
        "fresh_verification_required":true,"applied":!dry_run && unchanged.is_none(),"recovery":saved.is_some_and(|(_,identity)| identity.is_none())}),
    ))
}
