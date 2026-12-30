//! The admission lock has one owner. Only this thread allocates slots; scoped
//! tasks own their `SQLite` connection, execution credential and child group.
use super::{
    Code, Coordinator, Duration, Error, Executable, HashSet, Interrupt, Issue, Kind, Lock, Pass,
    Renderer, Result, State, Value, Write, line, run_gate, watch,
};
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::mpsc;
use trk_core::config::CheckSection;
use trk_core::execution::{Execution, GateRequest, conflicts};
use trk_core::waits::{AcceptedWait, WaitPayload};
use trk_core::{Ctx, Store};

pub(super) struct Progress<'a> {
    pub watch: &'a watch::Watch<'a>,
    pub output: &'a mut dyn Write,
    pub renderer: &'a Renderer,
    pub continuous: bool,
}

/// Forced selection never grants early replay of an isolated script.
pub(super) fn eligible(c: &Ctx<'_>, issue: &Issue) -> Result<Option<AcceptedWait>> {
    if issue.state != State::Waiting {
        return Ok(None);
    }
    let Some(wait) = c.accepted_wait(&issue.id)? else {
        return Ok(None);
    };
    let WaitPayload::Gated { gate } = &wait.payload else {
        return Ok(None);
    };
    if let Some(pending) = c.resumption(&issue.id)? {
        if !matches!(pending.request, trk_core::worker::Continuation::Gate { .. })
            || c.next_resumption()?
                .is_none_or(|next| next.seq != pending.seq)
        {
            return Ok(None);
        }
        return Ok(Some(wait));
    }
    if gate.observes_blockers() && issue.next_check_at.is_none() {
        return Ok(None);
    }
    if gate.handler.get("executor").is_some()
        && issue.last_check_at.is_some()
        && let Some(next) = issue.next_check_at.as_deref()
        && c.now
            < next
                .parse::<jiff::Timestamp>()
                .map_err(|e| Error::new(Code::Internal, e.to_string()))?
    {
        return Ok(None);
    }
    Ok(Some(wait))
}

struct Pending {
    issue: String,
    wait_id: String,
    request: GateRequest,
}

type Active = HashMap<String, GateRequest>;

/// Keep the priority/deadline order of each intake. Arrivals and newly due
/// retries join behind existing contenders, not ahead on every control poll.
fn enqueue(
    c: &Ctx<'_>,
    pending: &mut VecDeque<Pending>,
    active: &Active,
    queue: Vec<Issue>,
) -> Result<()> {
    let known: HashSet<_> = pending.iter().map(|p| p.issue.as_str()).collect();
    let mut arrivals = VecDeque::new();
    for issue in queue {
        if active.contains_key(&issue.id) || known.contains(issue.id.as_str()) {
            continue;
        }
        if let Some(wait) = eligible(c, &issue)? {
            arrivals.push_back(Pending {
                request: GateRequest::new(&issue.id, &wait)?,
                issue: issue.id,
                wait_id: wait.wait_id,
            });
        }
    }
    pending.append(&mut arrivals);
    Ok(())
}

fn capacity(limits: &CheckSection, active: &Active, request: &GateRequest) -> bool {
    trk_core::scheduler::capacity_blocks(limits, active.values(), request)
        .next()
        .is_none()
}

/// A skipped contender protects its whole key set, not just the key it
/// currently lacks. Disjoint requests can still use idle pool capacity.
fn fits(
    limits: &CheckSection,
    active: &Active,
    earlier: &BTreeSet<String>,
    request: &GateRequest,
) -> bool {
    capacity(limits, active, request)
        && !conflicts(earlier, &request.resources)
        && active
            .values()
            .all(|held| !conflicts(&held.resources, &request.resources))
}

fn initial_intake(c: &Ctx<'_>, active: &Active, queue: Vec<Issue>) -> Result<VecDeque<Pending>> {
    let mut pending = VecDeque::new();
    enqueue(c, &mut pending, active, queue)?;
    // A parked publisher already owns its keys. It must be able to
    // reconcile even if an earlier candidate or exclusive needs them.
    let fences = c.executions()?;
    if !fences.is_empty() {
        pending.make_contiguous().sort_by_key(|p| {
            !fences
                .iter()
                .any(|e| e.phase == "reconcile" && e.owner.wait_id.as_ref() == Some(&p.wait_id))
        });
    }
    Ok(pending)
}

fn admits(c: &Ctx<'_>, watch: Option<&watch::Watch<'_>>) -> Result<bool> {
    watch.map_or(Ok(true), |watch| watch.admits(c))
}

// Publish only on intake changes, never on a heartbeat or a reader's
// behalf. Running and retired waits are filtered by the snapshot.
fn publish_intake(
    owner: &Coordinator<'_>,
    store: &mut Store,
    watch: Option<&watch::Watch<'_>>,
    pending: &VecDeque<Pending>,
) -> Result<()> {
    store.write(&owner.actor, false, |c| {
        if admits(c, watch)? {
            owner.admitted(c)?;
            c.publish_intake(pending.iter().map(|p| p.wait_id.as_str()))?;
        }
        Ok(())
    })
}

fn reserve(
    owner: &Coordinator<'_>,
    store: &mut Store,
    watch: Option<&watch::Watch<'_>>,
    candidate: &Pending,
) -> Result<Option<(Issue, AcceptedWait, i64, Execution)>> {
    let mut fence = None;
    let reserved = store.write(&owner.actor, false, |c| {
        fence = watch
            .and_then(|watch| watch.drain)
            .map(crate::server::drain::Drain::reserve_gate);
        if !admits(c, watch)? {
            return Ok(None);
        }
        owner.admitted(c)?;
        let issue = c.issue(&candidate.issue)?;
        let Some(wait) = eligible(c, &issue)? else {
            return Ok(None);
        };
        if wait.wait_id != candidate.wait_id {
            return Ok(None);
        }
        let revision = c.issue_revision(&issue.id)?;
        let execution = c.reserve_execution(&issue.id, Kind::Gate, Some(&wait))?;
        Ok(Some((issue, wait, revision, execution)))
    });
    // The stop receipt must observe this reservation committed or rolled back.
    drop(fence);
    reserved
}

pub(super) fn run(
    owner: &Coordinator<'_>,
    store: &mut Store,
    queue: Vec<Issue>,
    interrupt: &Interrupt,
    executable: Option<&Executable>,
    mut progress: Option<&mut Progress<'_>>,
) -> Result<std::result::Result<Pass, Value>> {
    // Only the installation root can set capacities. Compare its bytes on
    // refill, not timestamps (including atomic swaps and same-size edits).
    let path = owner.env.config.path.join("config.toml");
    let root = owner
        .env
        .schema2
        .user
        .as_ref()
        .unwrap_or(&owner.env.schema2.project);
    let mut source = std::borrow::Cow::Borrowed(root.source(&root.root));
    let mut limits = std::borrow::Cow::Borrowed(&owner.env.user.check);
    let continuous = progress.as_ref().is_some_and(|p| p.continuous);
    let mut active = Active::new();
    let mut pending = store.read(None, |c| initial_intake(c, &active, queue))?;
    let watch = progress.as_ref().map(|p| p.watch);
    let drain = watch.and_then(|watch| watch.drain);
    if !pending.is_empty() {
        publish_intake(owner, store, watch, &pending)?;
    }
    let mut results = Vec::new();
    let mut admitted = 0;
    let mut failure = None;
    let (tx, rx) = mpsc::channel();
    let result = std::thread::scope(|scope| -> Result<_> {
        loop {
            interrupt.check()?;
            let mut blocked = None;
            let mut earlier = BTreeSet::new();
            let mut missing_pool = None;
            let mut deferred = 0;
            let enabled = store.read(None, |c| admits(c, watch))?;
            if enabled && !pending.is_empty() {
                let current = std::fs::read_to_string(&path)?;
                if current != source {
                    let schema = crate::schema2::Schema2::from_text(&owner.env.config, &current)?;
                    limits = std::borrow::Cow::Owned(schema.user_config(false)?.check);
                    source = std::borrow::Cow::Owned(current);
                }
            }
            for _ in 0..pending.len() {
                if failure.is_some()
                    || !enabled
                    || active.len() >= limits.concurrency
                    || earlier.contains("global")
                    || executable
                        .map(Executable::changed)
                        .transpose()?
                        .unwrap_or(false)
                {
                    break;
                }
                interrupt.check()?;
                let Some(candidate) = pending.pop_front() else {
                    break;
                };
                if let Some(pool) = &candidate.request.pool
                    && !limits.pools.contains_key(pool)
                {
                    missing_pool.get_or_insert_with(|| {
                        Error::new(
                            Code::ConfigInvalid,
                            format!(
                                "{}: restore [queue.pools] {pool} for accepted wait on {}",
                                path.display(),
                                candidate.issue
                            ),
                        )
                    });
                    pending.push_back(candidate);
                    deferred += 1;
                    continue;
                }
                if !fits(&limits, &active, &earlier, &candidate.request) {
                    earlier.extend(candidate.request.resources.iter().cloned());
                    pending.push_back(candidate);
                    deferred += 1;
                    continue;
                }
                let (issue, wait, revision, execution) =
                    match reserve(owner, store, watch, &candidate) {
                        Ok(Some(job)) => job,
                        Ok(None) => continue,
                        Err(Error::Coded(e))
                            if e.code == Code::Busy && e.detail.contains_key("holder") =>
                        {
                            blocked.get_or_insert_with(|| e.detail["holder"].clone());
                            earlier.extend(candidate.request.resources.iter().cloned());
                            pending.push_back(candidate);
                            deferred += 1;
                            continue;
                        }
                        Err(error) => return Err(error),
                    };
                let mut task = Lock::new(owner, execution);
                let done = tx.clone();
                let ordinal = admitted;
                std::thread::Builder::new()
                    .name(format!("gate-{}", issue.id))
                    .spawn_scoped(scope, move || {
                        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            let mut execute =
                                || run_gate(&mut task, interrupt, &issue, &wait, revision);
                            if let Some(drain) = drain {
                                drain.with_launcher(execute)
                            } else {
                                execute()
                            }
                        }))
                        .unwrap_or_else(|_| {
                            Err(Error::new(Code::Internal, "gate execution panicked"))
                        });
                        let result = task.release().and(result);
                        let _ = done.send((issue.id, ordinal, result));
                    })?;
                active.insert(candidate.issue, candidate.request);
                admitted += 1;
            }
            // A full global pool can interrupt a scan. Put skipped requests
            // back ahead of the unscanned tail before considering new work.
            pending.rotate_right(deferred);
            if active.is_empty() {
                if let Some(error) = failure.or(missing_pool) {
                    return Err(error);
                }
                if admitted == 0
                    && let Some(holder) = blocked
                {
                    return Ok(Err(holder));
                }
                results.sort_unstable_by_key(|(ordinal, _)| *ordinal);
                return Ok(Ok(Pass {
                    results: results.into_iter().map(|(_, view)| view).collect(),
                    gc: None,
                }));
            }
            if let Some(drain) = drain.filter(|drain| drain.stopping()) {
                // The scheduler already has the pinned store. Do not make
                // shutdown observers open SQLite or retain a connection.
                let gates = store.read(None, |c| {
                    super::lifecycle::active_gates(c, |pid, host, _| {
                        pid == i64::from(std::process::id()) && host == trk_core::system::hostname()
                    })
                });
                drain.set_gates(gates.ok());
            }
            // Completion wakes us immediately. The timed wake is only for
            // changes originating outside this coordinator (including stop).
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok((id, ordinal, result)) => {
                    active.remove(&id);
                    match result {
                        Ok(view) => {
                            if let Some(p) = progress.as_mut() {
                                writeln!(p.output, "{}", line(&view, p.renderer))?;
                            }
                            if !continuous {
                                results.push((ordinal, view));
                            }
                        }
                        Err(error) => {
                            failure.get_or_insert(error);
                        }
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => (),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    unreachable!("coordinator holds sender")
                }
            }
            if continuous && enabled && failure.is_none() && active.len() < limits.concurrency {
                let before = pending.len();
                store.read(None, |c| {
                    enqueue(c, &mut pending, &active, c.check_queue(false)?)
                })?;
                if pending.len() != before {
                    publish_intake(owner, store, watch, &pending)?;
                }
            }
        }
    });
    if let Some(drain) = drain.filter(|drain| drain.stopping()) {
        drain.set_gates(Some(Vec::new()));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(pool: Option<&str>, keys: &[&str]) -> GateRequest {
        GateRequest {
            pool: pool.map(str::to_owned),
            timer: false,
            locks_defaulted: false,
            resources: keys.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn slots_count_all_pools_and_keep_a_deadline_lane_except_at_one() {
        let mut limits = CheckSection {
            concurrency: 1,
            ..Default::default()
        };
        let mut active = Active::new();
        let mut timer = request(None, &["wait:deadline"]);
        timer.timer = true;
        let build = request(Some("build"), &["repository:a"]);
        assert!(capacity(&limits, &active, &build));
        active.insert("a".into(), request(Some("build"), &["repository:b"]));
        assert!(!capacity(&limits, &active, &timer));
        assert!(!capacity(&limits, &active, &build));
        limits.concurrency = 4;
        limits.pools.insert("build".into(), 1);
        assert!(!capacity(&limits, &active, &build));
        for name in ["github", "production"] {
            limits.pools.insert(name.into(), 1);
            let gate = request(Some(name), &[]);
            assert!(capacity(&limits, &active, &gate));
            active.insert(name.into(), request(Some(name), &[]));
            assert!(!capacity(&limits, &active, &gate));
        }
        limits.pools.insert("build".into(), 2);
        assert!(!capacity(&limits, &active, &build));
        assert!(capacity(&limits, &active, &timer));
        active.insert("d".into(), request(None, &[]));
        active.get_mut("d").unwrap().timer = true;
        assert!(!capacity(&limits, &active, &timer));
        active.remove("github");
        assert!(capacity(&limits, &active, &build));
    }

    #[test]
    fn conflicting_younger_work_cannot_extend_a_drain() {
        let limits = CheckSection::default();
        let mut active = Active::from([("a".into(), request(None, &["repository:a/base:main"]))]);
        let mut earlier = BTreeSet::new();
        let first = request(Some("build"), &["repository:a", "session:b"]);
        let later = request(None, &["session:b"]);
        let independent = request(Some("github"), &["session:c"]);
        let exclusive = request(None, &["global"]);
        assert!(!fits(&limits, &active, &earlier, &first));
        earlier.extend(first.resources.iter().cloned());
        assert!(!fits(&limits, &active, &earlier, &later));
        assert!(!fits(
            &limits,
            &active,
            &earlier,
            &request(None, &["repository:a/worktree:b"])
        ));
        assert!(fits(&limits, &active, &earlier, &independent));
        assert!(!fits(&limits, &active, &earlier, &exclusive));
        earlier.extend(exclusive.resources.iter().cloned());
        assert!(!fits(&limits, &active, &earlier, &independent));
        active.clear();
        earlier.clear();
        assert!(fits(&limits, &active, &earlier, &first));
        assert!(fits(&limits, &active, &earlier, &exclusive));
        active.insert("x".into(), exclusive);
        assert!(!fits(&limits, &active, &earlier, &later));
    }
}
