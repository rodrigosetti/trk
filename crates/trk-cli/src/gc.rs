//! Conservative cleanup of resources left by closed issues.

mod collection;
mod legacy_hc;
mod ownership;

use ownership::{Owner, Targets};

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde::Serialize;
use serde_json::{Value, json};
use trk_core::config::parse_duration;
use trk_core::error::{Code, Error, Result};
use trk_core::model::{Claim, State, parse_ts};
use trk_core::repository::file_identity;
use trk_core::run::{RunRecord, RunResources};
use trk_core::store::Ctx;
use trk_core::system::hostname;

use crate::env::Env;
use crate::herdr;
use crate::render::Out;

#[derive(Serialize)]
pub(crate) struct Resource {
    status: &'static str,
    reason: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    items: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    space: Option<String>,
}

impl Resource {
    pub(crate) fn new(status: &'static str, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            items: Vec::new(),
            space: None,
        }
    }

    pub(crate) fn in_space(mut self, space: &str) -> Self {
        self.space = Some(space.to_owned());
        self
    }

    fn summary(items: Vec<Value>, empty: &str) -> Self {
        let status = if items.iter().any(|v| v["status"] == "removed") {
            "removed"
        } else if items.iter().any(|v| v["status"] == "skipped") {
            "skipped"
        } else {
            "absent"
        };
        let reason = if items.is_empty() {
            empty.to_owned()
        } else {
            items
                .iter()
                .map(|v| v["reason"].as_str().unwrap_or_default())
                .collect::<Vec<_>>()
                .join("; ")
        };
        Self {
            status,
            reason,
            items,
            space: None,
        }
    }

    fn collected(&self) -> bool {
        self.status != "skipped" && self.items.iter().all(|item| item["status"] != "skipped")
    }
}

#[derive(Serialize)]
struct IssueResult {
    id: String,
    // Compatibility key for launcher-owned terminal resources (Rex: only the block).
    session: Resource,
    session_dir: Resource,
    worktree: Resource,
    branch: Resource,
    #[serde(skip_serializing_if = "Option::is_none")]
    gate_artifacts: Option<Resource>,
}

struct Plan {
    id: String,
    revision: i64,
    gate: Option<&'static str>,
}

struct Collection<'a> {
    env: &'a Env,
    cwd: &'a Path,
    host: Option<&'a str>,
    dry_run: bool,
    recovery: legacy_hc::Recovery,
    closed_spaces: BTreeSet<String>,
    errors: Vec<String>,
}

impl IssueResult {
    fn skipped(id: String, reason: &str) -> Self {
        Self {
            id,
            session: Resource::new("skipped", reason),
            session_dir: Resource::new("skipped", reason),
            worktree: Resource::new("skipped", reason),
            branch: Resource::new("skipped", reason),
            gate_artifacts: None,
        }
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<Output> {
    Ok(crate::env::git_command(repo)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .output()?)
}

fn diagnostic(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
    .trim()
    .to_owned()
}

fn checked_git(repo: &Path, args: &[&str]) -> Result<Vec<u8>> {
    let out = git(repo, args)?;
    if !out.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            format!("git {}: {}", args.join(" "), diagnostic(&out)),
        ));
    }
    Ok(out.stdout)
}

/// Resolve existing ancestors, including aliases of a protected checkout.
fn resolved(path: &Path) -> std::io::Result<PathBuf> {
    match std::fs::canonicalize(path) {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let parent = path
                .parent()
                .filter(|p| *p != path)
                .ok_or_else(|| std::io::Error::other("path has no resolvable parent"))?;
            let name = path
                .file_name()
                .ok_or_else(|| std::io::Error::other("path is not normalized"))?;
            Ok(resolved(parent)?.join(name))
        }
        Err(e) => Err(e),
    }
}

fn host_matches(claim: &Claim, host: Option<&str>) -> bool {
    host.is_some() && claim.host.as_deref() == host
}

#[expect(
    clippy::too_many_arguments,
    reason = "Keep host/protection gates and per-collection recovery state explicit at the cleanup boundary"
)]
fn session(
    env: &Env,
    owner: &Owner,
    primary: Option<&Path>,
    host: Option<&str>,
    protected: &[String],
    dry_run: bool,
    recovery: &mut legacy_hc::Recovery,
    closed_spaces: &mut BTreeSet<String>,
) -> Result<Resource> {
    let claim = &owner.claim;
    if !host_matches(claim, host) {
        return Ok(Resource::new(
            "skipped",
            "terminal belongs to another or unknown host",
        ));
    }
    if let Some(record) = owner.run.as_ref().and_then(|r| r.rex.as_ref()) {
        return crate::rex::close(record, protected, dry_run);
    }
    let Some(terminal) = claim.terminal.as_deref() else {
        return Ok(Resource::new("skipped", "claim has no recorded terminal"));
    };
    let launcher =
        match crate::launcher::recorded(env, claim.run_id.as_deref(), claim.launcher.as_deref()) {
            Ok(Some(launcher)) => launcher,
            Ok(None) => {
                return Ok(legacy_hc::recover(
                    primary,
                    owner.recovered,
                    claim,
                    terminal,
                    protected,
                    dry_run,
                    recovery,
                ));
            }
            Err(error) if error.code() == Code::ConfigInvalid => {
                return Ok(Resource::new("skipped", error.message()));
            }
            Err(error) => return Err(error),
        };
    if launcher.is_rex() {
        return Ok(Resource::new(
            "skipped",
            "Rex claim has no recorded owned block",
        ));
    }
    if launcher.is_herdr() {
        return herdr::close_session(env, claim, protected, dry_run, closed_spaces);
    }
    if protected.iter().any(|other| other == terminal)
        || std::env::var("HC_TERMINAL_ID").is_ok_and(|own| own == terminal)
    {
        return Ok(Resource::new(
            "skipped",
            "terminal is current or in use by another session",
        ));
    }
    let Some(close) = launcher
        .profile
        .close
        .as_deref()
        .filter(|close| !close.is_empty())
    else {
        return Ok(Resource::new(
            "skipped",
            "launcher does not support closing terminals",
        ));
    };
    match launcher.exists(terminal) {
        Some(false) => return Ok(Resource::new("absent", "terminal is already gone")),
        Some(true) => {}
        None => {
            return Ok(Resource::new(
                "skipped",
                "terminal liveness is unknown; restore the recorded launcher's exists operation and retry trk gc",
            ));
        }
    }
    if !dry_run
        && let Some((false, output)) = launcher.operation(Some(close), terminal, None, false)?
    {
        return Err(Error::new(
            Code::InvalidState,
            format!("launcher close failed: {output}"),
        ));
    }
    Ok(Resource::new(
        "removed",
        format!(
            "{} terminal {terminal}",
            if dry_run { "would remove" } else { "removed" }
        ),
    ))
}

fn session_dir(owner: &Owner, targets: &Targets, cwd: &Path, dry_run: bool) -> Result<Resource> {
    let Some(proof) = &owner.resources else {
        return Ok(Resource::new(
            "skipped",
            "no materialized session ownership for this claim",
        ));
    };
    let path = proof.session_dir.as_path();
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Resource::new(
                "absent",
                "session directory is already absent",
            ));
        }
        Err(e) => return Err(e.into()),
    };
    if !metadata.is_dir()
        || path.canonicalize().as_deref().ok() != Some(path)
        || file_identity(path).ok().as_ref() != Some(&proof.session_identity)
        || targets.protects(path)
    {
        return Ok(Resource::new(
            "skipped",
            "session directory changed identity, is symlinked or is in use",
        ));
    }
    if cwd.starts_with(path) {
        return Ok(Resource::new(
            "skipped",
            "session directory contains the current working directory",
        ));
    }
    if !dry_run {
        std::fs::remove_dir_all(path)?;
    }
    Ok(Resource::new(
        "removed",
        format!(
            "{} session directory {}",
            if dry_run { "would remove" } else { "removed" },
            path.display()
        ),
    ))
}

#[derive(Clone, Copy)]
struct GitOwner<'a> {
    run: &'a RunRecord,
    proof: &'a RunResources,
    checkout: &'a trk_core::repository::Checkout,
    path: &'a Path,
    name: &'a str,
}

impl<'a> GitOwner<'a> {
    fn recorded(owner: &'a Owner) -> Option<Self> {
        let run = owner.run.as_ref()?;
        Some(Self {
            run,
            proof: owner.resources.as_ref()?,
            checkout: run.checkout.as_ref()?,
            path: Path::new(run.worktree.as_deref()?),
            name: run.branch.as_deref()?,
        })
    }
}

fn worktree(
    owner: GitOwner<'_>,
    targets: &Targets,
    env: &Env,
    cwd: &Path,
    dry_run: bool,
) -> Result<Resource> {
    let GitOwner {
        run,
        proof,
        checkout,
        path,
        name,
    } = owner;
    let repo = Path::new(&checkout.primary_root);
    let home = &env.loc.home.dir;
    if !path.is_absolute()
        || path == repo
        || home.starts_with(path)
        || ["checks", "sessions", "backups", "archives", "config.toml"]
            .iter()
            .any(|root| path.starts_with(home.join(root)))
        || targets.protects(path)
    {
        return Ok(Resource::new(
            "skipped",
            "worktree overlaps a protected checkout, installation resource or live attempt",
        ));
    }
    if let Err(error) = checkout.check_metadata() {
        return Ok(Resource::new("skipped", error.message()));
    }
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Resource::new("absent", "worktree is already absent"));
        }
        Ok(m)
            if m.is_dir()
                && path.canonicalize().as_deref().ok() == Some(path)
                && std::fs::symlink_metadata(path.join(".git")).is_ok_and(|m| m.is_file())
                && (proof.branch_log.is_none()
                    || RunResources::branch_identity(run) == proof.branch_log)
                && proof.worktree_identity.is_some()
                && file_identity(path).ok() == proof.worktree_identity => {}
        _ => {
            return Ok(Resource::new(
                "skipped",
                "worktree path is symlinked or changed identity",
            ));
        }
    }
    if cwd.starts_with(path) {
        return Ok(Resource::new(
            "skipped",
            "worktree contains the current working directory",
        ));
    }
    if let Err(error) = crate::run::verify_linked_worktree(repo, path, &run.issue_id, name) {
        return Ok(Resource::new("skipped", error.message()));
    }
    let list = checked_git(repo, &["worktree", "list", "--porcelain", "-z"])?;
    let mut matching = false;
    let mut locked = false;
    for field in list.split(|b| *b == 0) {
        if let Some(p) = field.strip_prefix(b"worktree ") {
            matching = p == path.as_os_str().as_encoded_bytes();
        } else if matching && (field == b"locked" || field.starts_with(b"locked ")) {
            locked = true;
        }
    }
    if locked {
        return Ok(Resource::new("skipped", "git worktree is locked"));
    }
    let p = path
        .to_str()
        .ok_or_else(|| Error::new(Code::InvalidState, "non-UTF-8 worktree path"))?;
    let status = checked_git(
        path,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ],
    )?;
    if !status.is_empty() {
        return Ok(Resource::new(
            "skipped",
            "worktree has modified or untracked files",
        ));
    }
    if !dry_run {
        if checkout.check_metadata().is_err()
            || file_identity(path).ok() != proof.worktree_identity
            || path.canonicalize().as_deref().ok() != Some(path)
            || crate::env::git(path, &["symbolic-ref", "--quiet", "HEAD"])
                != Some(format!("refs/heads/{name}"))
        {
            return Ok(Resource::new(
                "skipped",
                "checkout changed during worktree inspection",
            ));
        }
        let out = git(repo, &["worktree", "remove", "--", p])?;
        if !out.status.success() {
            let reason = diagnostic(&out);
            // Git also refuses clean worktrees containing submodules without force.
            if reason.contains("contains submodules")
                || reason.contains("modified or untracked")
                || reason.contains("locked")
            {
                return Ok(Resource::new("skipped", reason));
            }
            return Err(Error::new(
                Code::InvalidState,
                format!("git worktree remove: {reason}"),
            ));
        }
    } else if path.join(".gitmodules").exists() {
        return Ok(Resource::new(
            "skipped",
            "worktree contains submodules; git may require force",
        ));
    }
    Ok(Resource::new(
        "removed",
        format!(
            "{} worktree {p}",
            if dry_run { "would remove" } else { "removed" }
        ),
    ))
}

fn branch(
    owner: GitOwner<'_>,
    worktrees_clear: bool,
    planned_paths: &BTreeSet<PathBuf>,
    dry_run: bool,
) -> Result<Resource> {
    let GitOwner {
        run,
        proof,
        checkout,
        name: id,
        ..
    } = owner;
    if let Err(error) = checkout.check_metadata() {
        return Ok(Resource::new("skipped", error.message()));
    }
    let repo = Path::new(&checkout.primary_root);
    let reference = format!("refs/heads/{id}");
    let exists = git(repo, &["show-ref", "--verify", "--quiet", &reference])?;
    if exists.status.code() == Some(1) {
        return Ok(Resource::new("absent", "branch is already absent"));
    }
    if !exists.status.success() {
        return Err(Error::new(
            Code::InvalidState,
            format!("cannot inspect branch: {}", diagnostic(&exists)),
        ));
    }
    if !worktrees_clear {
        return Ok(Resource::new(
            "skipped",
            "worktree was not removed or already absent",
        ));
    }
    if proof.branch_log.is_none() || RunResources::branch_identity(run) != proof.branch_log {
        return Ok(Resource::new(
            "skipped",
            "branch identity changed or cannot be verified",
        ));
    }
    if dry_run {
        // branch -d checks the upstream when configured, otherwise HEAD.
        let upstream = git(
            repo,
            &["rev-parse", "--verify", &format!("{id}@{{upstream}}")],
        )?;
        let upstream = String::from_utf8_lossy(&upstream.stdout);
        let base = if upstream.trim().is_empty() {
            "HEAD"
        } else {
            upstream.trim()
        };
        let merged = git(repo, &["merge-base", "--is-ancestor", &reference, base])?;
        if merged.status.code() == Some(1) {
            return Ok(Resource::new("skipped", "branch is not fully merged"));
        }
        if !merged.status.success() {
            return Err(Error::new(Code::InvalidState, diagnostic(&merged)));
        }
        let list = checked_git(repo, &["worktree", "list", "--porcelain", "-z"])?;
        let branch_field = format!("branch {reference}");
        let mut planned = false;
        for field in list.split(|b| *b == 0) {
            if let Some(path) = field.strip_prefix(b"worktree ") {
                planned = std::str::from_utf8(path)
                    .ok()
                    .and_then(|path| resolved(Path::new(path)).ok())
                    .is_some_and(|path| planned_paths.contains(&path));
            } else if field == branch_field.as_bytes() && !planned {
                return Ok(Resource::new(
                    "skipped",
                    "branch is still checked out in a retained worktree",
                ));
            }
        }
    } else {
        let out = git(repo, &["branch", "-d", "--", id])?;
        if !out.status.success() {
            let reason = diagnostic(&out);
            if reason.contains("not fully merged")
                || reason.contains("used by worktree")
                || reason.contains("checked out")
            {
                return Ok(Resource::new("skipped", reason));
            }
            return Err(Error::new(
                Code::InvalidState,
                format!("git branch -d: {reason}"),
            ));
        }
    }
    Ok(Resource::new(
        "removed",
        format!(
            "{} branch {id}",
            if dry_run { "would remove" } else { "removed" }
        ),
    ))
}

/// Collect under the caller's queue lock. Database planning, per-issue
/// reservation and result recording are short transactions; effects are not.
pub(crate) fn collect(
    env: &Env,
    ids: &[String],
    dry_run: bool,
    abandoned: bool,
    older_than: Option<&str>,
    sweep: bool,
) -> Result<Value> {
    let mode = if sweep {
        CollectionMode::Sweep
    } else {
        CollectionMode::Manual { legacy_hc: false }
    };
    collect_with_recovery(env, ids, dry_run, abandoned, older_than, mode)
}

#[derive(Clone, Copy)]
enum CollectionMode {
    Sweep,
    Manual { legacy_hc: bool },
}

fn collect_with_recovery(
    env: &Env,
    ids: &[String],
    dry_run: bool,
    abandoned: bool,
    older_than: Option<&str>,
    mode: CollectionMode,
) -> Result<Value> {
    let sweep = matches!(mode, CollectionMode::Sweep);
    let age = older_than.map(parse_duration).transpose()?;
    let actor = env.actor()?;
    let mut store = env.store()?;
    store.conn().pragma_update(None, "synchronous", "FULL")?;
    let plans = store.write(actor, dry_run, |c| {
        let ids = if ids.is_empty() {
            let query = if sweep {
                "SELECT id FROM issue WHERE state = 'closed'
                 AND gc_collected_at IS NULL ORDER BY id"
            } else {
                "SELECT id FROM issue WHERE state = 'closed' ORDER BY id"
            };
            let mut stmt = c.conn.prepare(query)?;
            stmt.query_map([], |r| r.get::<_, String>(0))?
                .collect::<std::result::Result<Vec<_>, _>>()?
        } else {
            ids.iter()
                .map(|id| c.resolve_id(id))
                .collect::<Result<BTreeSet<_>>>()?
                .into_iter()
                .collect()
        };
        ids.into_iter()
            .map(|id| {
                let gate = eligibility(c, &id, abandoned, age)?;
                // Read owners only after revalidating the lifecycle and reserving it.
                Ok(Plan {
                    revision: c.issue_revision(&id)?,
                    id,
                    gate,
                })
            })
            .collect::<Result<Vec<_>>>()
    })?;
    let mut results = Vec::new();
    let mut errors = Vec::new();
    // Avoid resource probes altogether when cleanup has no pending issues.
    if plans.iter().any(|plan| plan.gate.is_none()) {
        let host = hostname();
        let cwd = std::fs::canonicalize(std::env::current_dir()?)?;
        let pid = i64::from(std::process::id());
        let mut collection = Collection {
            env,
            cwd: &cwd,
            host,
            dry_run,
            recovery: legacy_hc::Recovery::new(matches!(
                mode,
                CollectionMode::Manual { legacy_hc: true }
            )),
            closed_spaces: BTreeSet::new(),
            errors: Vec::new(),
        };
        for plan in plans {
            let Plan { id, revision, gate } = plan;
            if let Some(reason) = gate {
                if !sweep {
                    results.push(IssueResult::skipped(id, reason));
                }
                continue;
            }
            // Reopening/reclaiming after the snapshot invalidates the plan,
            // even if the issue was closed again within the same clock tick.
            // The reservation fences this issue, not unrelated writers, until
            // its external effects and result recording have finished.
            let targets = store.write(actor, dry_run, |c| {
                if c.issue_revision(&id)? != revision
                    || eligibility(c, &id, abandoned, age)?.is_some()
                {
                    return Ok(None);
                }
                if !dry_run && !c.gc_reserve(&id, revision, pid)? {
                    return Ok(None);
                }
                let execution = c.reserve_execution(&id, trk_core::execution::Kind::Gc, None)?;
                execution.phase(c, "cleanup", None)?;
                Ok(Some((Targets::load(c, &id, host)?, execution)))
            })?;
            let Some((mut targets, execution)) = targets else {
                if !sweep {
                    results.push(IssueResult::skipped(id, "issue changed since gc planning"));
                }
                continue;
            };
            targets.protected.extend(
                ["config.toml", "checks", "backups", "archives"]
                    .map(|name| env.loc.home.dir.join(name)),
            );
            let mut removed = Vec::new();
            let mut result = collection.collect_targets(id, &targets, &mut removed)?;
            result.gate_artifacts = targets.gate_artifacts;
            if !dry_run {
                store.write(actor, false, |c| {
                    execution.phase(c, "finished", None)?;
                    let current = c.issue_revision(&result.id)? == revision
                        && eligibility(c, &result.id, abandoned, age)?.is_none();
                    for payload in collection.recovery.receipts.drain(..) {
                        c.event(Some(&result.id), "note", payload)?;
                    }
                    if !removed.is_empty() {
                        c.event(
                            Some(&result.id),
                            "note",
                            json!({"body": format!("trk gc: {}.", removed.join("; "))}),
                        )?;
                    }
                    if !c.gc_finish(
                        &result.id,
                        pid,
                        current
                            && result.session.collected()
                            && result.session_dir.collected()
                            && result.worktree.collected()
                            && result.branch.collected(),
                    )? {
                        return Err(Error::new(Code::Busy, "GC reservation changed"));
                    }
                    execution.release(c)
                })?;
            }
            results.push(result);
        }
        errors = collection.errors;
    } else if !sweep {
        results.extend(plans.into_iter().filter_map(|plan| {
            plan.gate
                .map(|reason| IssueResult::skipped(plan.id, reason))
        }));
    }
    let mut data = json!({"dry_run": dry_run, "issues": results});
    if !errors.is_empty() {
        data["errors"] = json!(errors);
    }
    Ok(data)
}

fn eligibility(
    c: &Ctx<'_>,
    id: &str,
    abandoned: bool,
    age: Option<jiff::SignedDuration>,
) -> Result<Option<&'static str>> {
    let issue = c.issue(id)?;
    Ok(if issue.state != State::Closed {
        Some("issue is not closed")
    } else if c.active_claim(id)?.is_some() {
        Some("issue has an active claim")
    } else if issue.waiting_reason.is_some() {
        Some("issue has waiting state")
    } else if c.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM run WHERE issue_id = ?1 AND ended_at IS NULL
         UNION ALL SELECT 1 FROM worker_attempt WHERE issue = ?1 AND phase <> 'ended'
         UNION ALL SELECT 1 FROM check_lock WHERE current_issue_id = ?1)",
        [id],
        |row| row.get::<_, bool>(0),
    )? {
        Some("issue has a live execution attempt")
    } else if c.conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM import_mapping WHERE issue_id = ?1)
         AND NOT EXISTS(SELECT 1 FROM event e WHERE e.issue_id = ?1 AND e.op = 'set'
             AND json_type(e.payload, '$.run_resources') = 'object'
             AND NOT EXISTS (SELECT 1 FROM import_mapping m WHERE m.event_seq = e.seq))",
        [id],
        |row| row.get::<_, bool>(0),
    )? {
        Some("imported history has no local ownership proof")
    } else if issue.close_reason.as_deref() != Some("done")
        && !(abandoned && issue.close_reason.as_deref() == Some("abandoned"))
    {
        Some("issue was abandoned; use --abandoned")
    } else if age.is_some_and(|age| {
        issue
            .closed_at
            .as_deref()
            .and_then(parse_ts)
            .is_none_or(|at| c.now - at < age)
    }) {
        Some("issue closed more recently than --older-than (or closure time is unknown)")
    } else {
        None
    })
}

pub(crate) fn run(
    env: &Env,
    ids: &[String],
    dry_run: bool,
    abandoned: bool,
    older_than: Option<&str>,
    legacy_hc: bool,
) -> Result<Out> {
    if legacy_hc && ids.is_empty() {
        return Err(Error::new(
            Code::InvalidState,
            "--legacy-hc requires explicit issue IDs and independently verified hc provenance",
        ));
    }
    let data = crate::check::with_gc_lock(env, dry_run, || {
        collect_with_recovery(
            env,
            ids,
            dry_run,
            abandoned,
            older_than,
            CollectionMode::Manual { legacy_hc },
        )
    })?;
    if let Some(errors) = data["errors"].as_array() {
        let message = errors
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("; ");
        return Err(Error::new(Code::InvalidState, message).with_detail("gc", data));
    }
    let issues = data["issues"]
        .as_array()
        .ok_or_else(|| Error::new(Code::Internal, "GC report omitted issue results"))?;
    let mut text = String::new();
    for issue in issues {
        let _ = writeln!(
            text,
            "{}{}",
            issue["id"].as_str().unwrap_or_default(),
            if dry_run { " (dry-run)" } else { "" }
        );
        for (name, resource) in [
            ("terminal", &issue["session"]),
            ("session_dir", &issue["session_dir"]),
            ("worktree", &issue["worktree"]),
            ("branch", &issue["branch"]),
            ("gate_artifacts", &issue["gate_artifacts"]),
        ] {
            if resource.is_null() {
                continue;
            }
            let _ = writeln!(
                text,
                "  {name}: {} — {}",
                resource["status"].as_str().unwrap_or_default(),
                resource["reason"].as_str().unwrap_or_default()
            );
        }
    }
    if issues.is_empty() {
        text.push_str("No closed issues to clean up.\n");
    }
    Ok(Out::Text(text, data))
}

fn capture(result: Result<Resource>, errors: &mut Vec<String>) -> Resource {
    match result {
        Ok(resource) => resource,
        Err(error) => {
            let reason = error.to_string();
            errors.push(reason.clone());
            Resource::new("skipped", reason)
        }
    }
}

fn protected_terminals(c: &Ctx<'_>, issue: &str, host: Option<&str>) -> Result<Vec<String>> {
    let mut stmt = c.conn.prepare(
        "SELECT c.terminal FROM claim c JOIN issue i ON i.id = c.issue_id
         WHERE c.issue_id != ?1 AND c.host = ?2 AND c.terminal IS NOT NULL
         AND (c.released_at IS NULL OR (i.state = 'waiting'
              AND c.id = (SELECT max(latest.id) FROM claim latest WHERE latest.issue_id = c.issue_id)))
         UNION
         SELECT r.block_id FROM rex_run r JOIN claim c ON c.run_id = r.run_id
         JOIN issue i ON i.id = c.issue_id
         WHERE c.issue_id != ?1 AND c.host = ?2 AND r.block_id IS NOT NULL
         AND (c.released_at IS NULL OR (i.state = 'waiting'
              AND c.id = (SELECT max(latest.id) FROM claim latest WHERE latest.issue_id = c.issue_id)))"
    )?;
    Ok(stmt
        .query_map((issue, host), |r| r.get(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?)
}
