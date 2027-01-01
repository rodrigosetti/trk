use super::{
    BTreeSet, Collection, IssueResult, Owner, Path, Resource, Result, Targets, Value, branch,
    capture, file_identity, host_matches, json, resolved, session, session_dir, worktree,
};

fn item(owner: &Owner, resource: Resource, removed: &mut Vec<String>) -> Result<Value> {
    if resource.status == "removed" {
        removed.push(resource.reason.clone());
    }
    let mut item = serde_json::to_value(resource)?;
    if let Some(run) = &owner.run {
        item["run_id"] = json!(run.id);
        item["repository_id"] = json!(run.repository_id);
    }
    Ok(item)
}

// Manual cwd observations neither authorize nor veto a proven owner.
fn manual_observation(
    owner: &Owner,
    targets: &Targets,
    path: &Path,
    primary: Option<&Path>,
) -> bool {
    owner.run.is_none()
        && (primary.is_some_and(|root| resolved(path).is_ok_and(|p| p == root))
            || targets.owners.iter().any(|o| {
                o.resources
                    .as_ref()
                    .is_some_and(|r| r.worktree == owner.claim.worktree)
            }))
}

impl Collection<'_> {
    pub(super) fn collect_targets(
        &mut self,
        id: String,
        targets: &Targets,
        removed: &mut Vec<String>,
    ) -> Result<IssueResult> {
        if targets.live(self.host) {
            return Ok(IssueResult::skipped(
                id,
                "run supervisor is still live or its identity is uncertain",
            ));
        }
        let primary = targets
            .checkout
            .as_ref()
            .map(|r| Path::new(&r.primary_root));
        if let Some(checkout) = &targets.checkout
            && let Err(error) = checkout.require_available()
        {
            return Ok(IssueResult::skipped(id, &error.message()));
        }
        let home = &self.env.loc.home;
        let home_identity = file_identity(&home.dir)?;
        let mut sessions = Vec::new();
        let mut directories = Vec::new();
        let mut paths = Vec::new();
        let mut branches = Vec::new();
        let mut branch_owners = Vec::new();
        let mut planned_paths = BTreeSet::new();
        let mut seen_paths = BTreeSet::new();
        let mut seen_branches = BTreeSet::new();
        let mut seen_terminals = BTreeSet::new();
        for owner in &targets.owners {
            let claim = &owner.claim;
            let rex = owner.run.as_ref().and_then(|r| r.rex.as_ref());
            let blocked = owner.blocked.or_else(|| {
                if !host_matches(claim, self.host) {
                    Some("resource belongs to another or unknown host")
                } else if owner.resources.as_ref().is_some_and(|proof| {
                    proof.home_identity != home_identity
                        || uuid::Uuid::parse_str(&proof.run_id).is_err()
                        || proof.session_dir.as_path()
                            != home.sessions_dir().join(proof.run_id.as_str())
                }) {
                    Some("resource belongs to a different installation")
                } else {
                    None
                }
            });
            let terminal = claim
                .terminal
                .as_deref()
                .or_else(|| rex.map(|r| r.block_id.as_deref().unwrap_or(&r.run_id)));
            if let Some(terminal) = terminal
                && seen_terminals.insert((
                    &claim.host,
                    &claim.launcher,
                    terminal,
                    rex.map(|r| &r.run_id),
                ))
            {
                let resource = if let Some(reason) = blocked {
                    Resource::new("skipped", reason)
                } else {
                    capture(
                        session(
                            self.env,
                            owner,
                            primary,
                            self.host,
                            &targets.terminals,
                            self.dry_run,
                            &mut self.recovery,
                            &mut self.closed_spaces,
                        ),
                        &mut self.errors,
                    )
                };
                let mut entry = item(owner, resource, removed)?;
                entry["terminal"] = json!(terminal);
                sessions.push(entry);
            }
            if owner.resources.is_some() || claim.actor.starts_with("agent:") {
                let terminal_skipped = terminal.is_some_and(|terminal| {
                    sessions
                        .iter()
                        .any(|entry| entry["terminal"] == terminal && entry["status"] == "skipped")
                });
                let resource = if let Some(reason) = blocked {
                    Resource::new("skipped", reason)
                } else if terminal_skipped {
                    Resource::new(
                        "skipped",
                        "session directory retained while terminal cleanup is skipped",
                    )
                } else if let Some(error) = targets
                    .checkout
                    .as_ref()
                    .and_then(|repo| repo.check_metadata().err())
                {
                    Resource::new("skipped", error.message())
                } else {
                    capture(
                        session_dir(owner, targets, self.cwd, self.dry_run),
                        &mut self.errors,
                    )
                };
                let mut entry = item(owner, resource, removed)?;
                if let Some(proof) = &owner.resources {
                    entry["path"] = json!(proof.session_dir);
                }
                directories.push(entry);
            }
            let Some(path) = claim.worktree.as_deref().map(Path::new) else {
                continue;
            };
            if manual_observation(owner, targets, path, primary) {
                continue;
            }
            if !seen_paths.insert((&claim.host, path)) {
                continue;
            }
            let resource = if let Some(reason) = blocked {
                Resource::new("skipped", reason)
            } else if let Some(git) = super::GitOwner::recorded(owner) {
                if seen_branches.insert(git.name) {
                    branch_owners.push((owner, git));
                }
                if targets.adopted_branches.contains(git.name) {
                    Resource::new("skipped", "adopted worktree is not disposable launch state")
                } else {
                    capture(
                        worktree(git, targets, self.env, self.cwd, self.dry_run),
                        &mut self.errors,
                    )
                }
            } else if std::fs::symlink_metadata(path)
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                Resource::new("absent", "worktree is already absent")
            } else {
                Resource::new(
                    "skipped",
                    "no materialized worktree and branch ownership for this claim",
                )
            };
            if resource.status == "removed" {
                planned_paths.insert(path.to_owned());
            }
            let mut entry = item(owner, resource, removed)?;
            entry["path"] = json!(path);
            paths.push(entry);
        }
        let worktree = Resource::summary(paths, "no recorded worktrees");
        for (owner, git) in branch_owners {
            let resource = if targets.adopted_branches.contains(git.name) {
                Resource::new("skipped", "adopted branch is not disposable launch state")
            } else {
                capture(
                    branch(git, worktree.collected(), &planned_paths, self.dry_run),
                    &mut self.errors,
                )
            };
            let mut entry = item(owner, resource, removed)?;
            entry["branch"] = json!(git.name);
            branches.push(entry);
        }
        let branch = if branches.is_empty() && !worktree.collected() {
            Resource::new("skipped", "no verified branch owner")
        } else {
            Resource::summary(branches, "no recorded worktrees or associated branch")
        };
        Ok(IssueResult {
            id,
            session: Resource::summary(sessions, "no recorded terminals"),
            session_dir: Resource::summary(directories, "no recorded session directories"),
            worktree,
            branch,
            gate_artifacts: None,
        })
    }
}
