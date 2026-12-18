//! Narrow legacy exception: archive a disposed failure, never complete its wait.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::process::{Command, Output};

use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use trk_core::Result;
use trk_core::repository::Checkout;
use trk_core::waits::{GateEvidence, GateResultRecord, WaitPayload};

use super::{DIR_NAME, archive, digest, invalid};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format: u32,
    entries: Vec<Entry>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    source: String,
    wait_id: String,
    disposition: Disposition,
    later_wait_id: Option<String>,
    #[serde(default)]
    effect_notes: Vec<i64>,
    reviewer: String,
    reason: String,
    evidence_sha256: Option<String>,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
enum Disposition {
    PreJournalStop,
    SupersededFailure,
    AbandonedFailure,
}

pub(super) type Entries = BTreeMap<String, Entry>;
pub(super) type Sources = BTreeMap<String, Entries>;

pub(super) fn load(path: Option<&Path>) -> Result<(Value, Sources)> {
    let Some(path) = path else {
        return Ok((Value::Null, Sources::new()));
    };
    require(
        path.canonicalize()? == path,
        "publication review path must be canonical and not linked",
    )?;
    let bytes = fs::read(regular(path)?)?;
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    require(
        manifest.format == 1 && !manifest.entries.is_empty(),
        "empty or unsupported publication review",
    )?;
    let mut sources = Sources::new();
    for entry in manifest.entries {
        require(
            wait_name(&entry.wait_id)
                && entry.later_wait_id.as_deref().is_none_or(wait_name)
                && !entry.reviewer.trim().is_empty()
                && !entry.reason.trim().is_empty(),
            "publication review needs exact waits, reviewer and reason",
        )?;
        let entries = sources.entry(entry.source.clone()).or_default();
        let wait = entry.wait_id.clone();
        require(
            entries.insert(wait, entry).is_none(),
            "duplicate publication review entry",
        )?;
    }
    Ok((json!({"path":path,"sha256":hash(&bytes)}), sources))
}

fn hash(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!(
        "sha256:{}",
        data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
    )
}

fn require(ok: bool, message: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(invalid(message)) }
}

fn wait_name(name: &str) -> bool {
    name.strip_prefix("wait-")
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok_and(|uuid| uuid.to_string() == id))
}

fn regular(path: &Path) -> Result<&Path> {
    let meta = path.symlink_metadata()?;
    require(
        meta.is_file() && meta.nlink() == 1,
        "publication evidence must be a regular file without hard links",
    )?;
    Ok(path)
}

fn text<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid(format!("missing publication binding: {key}")))
}

fn oid(value: &Value, key: &str) -> Result<String> {
    let value = text(value, key)?;
    require(
        matches!(value.len(), 40 | 64)
            && value
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "invalid publication OID",
    )?;
    Ok(value.to_owned())
}

fn exact_rows(
    mut rows: impl Iterator<Item = rusqlite::Result<(i64, String)>>,
    name: &str,
) -> Result<(i64, Value, String)> {
    let (seq, bytes) = rows
        .next()
        .transpose()?
        .ok_or_else(|| invalid(format!("missing {name}")))?;
    require(
        rows.next().transpose()?.is_none(),
        &format!("ambiguous {name}"),
    )?;
    Ok((seq, serde_json::from_str(&bytes)?, hash(bytes.as_bytes())))
}

struct History {
    wait: Value,
    observation: Value,
    attestations: Value,
    issue: String,
    revision: i64,
    disposition_seq: i64,
    bindings: Value,
    identity: String,
    verification: String,
    evidence: Value,
}

fn landing_pin(pin: &str) -> Result<&str> {
    pin.strip_prefix("sha256:")
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(|| invalid("invalid local landing pin"))
}

impl History {
    fn read(
        db: &Connection,
        dir: &Path,
        repo: &Checkout,
        id: &str,
        disposition: &str,
    ) -> Result<Self> {
        let (issue, revision, claim, raw, state, close): (String, i64, i64, String, String, String) = db.query_row(
            "SELECT w.issue_id,w.revision,w.original_claim,w.snapshot,i.state,coalesce(i.close_reason,'')
             FROM accepted_wait w JOIN issue i ON i.id=w.issue_id WHERE w.wait_id=?1", [id],
            |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)),
        )?;
        require(
            state == "closed"
                && !db.query_row(
                    "SELECT EXISTS(SELECT 1 FROM claim WHERE issue_id=?1 AND released_at IS NULL)",
                    [&issue],
                    |r| r.get::<_, bool>(0),
                )?,
            "publication issue is still open or owned",
        )?;
        let wait: Value = serde_json::from_str(&raw)?;
        let context = &wait["context"];
        let handler = &wait["handler"];
        let broker = &handler["brokers"]["branch:land"];
        let pin = text(&handler["pin"], "sha256")?;
        let pin_hex = landing_pin(pin)?;
        let tracker = Path::new(&repo.primary_root).join(DIR_NAME);
        let pin_rel = Path::new("checks/artifacts")
            .join(pin_hex)
            .join("local-merged");
        let pin_path = tracker.join(&pin_rel);
        require(
            wait["wait_id"] == id
                && wait["revision"] == revision
                && wait["original_claim"]["id"] == claim
                && wait["original_claim"]["issue_id"] == issue
                && wait["original_claim"]["worktree"] == context["worktree"]
                && Path::new(text(context, "worktree")?).is_absolute()
                && wait["kind"] == "gated"
                && wait["gate"] == "std.gates.local-merged"
                && wait["purpose"] == "completion"
                && wait["on_pass"] == "close"
                && wait["inputs"] == json!({})
                && wait["obligations"]["landing"] == "landings.local_merge"
                && context["landing"] == "landings.local_merge"
                && context["policy"] == json!({"delivery":"verified-local"})
                && context["issue"] == issue
                && context["repository"] == repo.git_common_dir
                && context["primary_worktree"] == repo.primary_root
                && (wait["repository"].is_null()
                    || (wait["repository"]["primary_root"] == repo.primary_root
                        && wait["repository"]["git_common_dir"] == repo.git_common_dir
                        && wait["repository"]["git_identity"] == repo.git_identity))
                && context["branch"] == context["head"]
                && context["head"] != context["base"]
                && context["definition_fingerprint"] == wait["definition_fingerprint"]
                && handler["kind"] == "executable"
                && handler["protocol"] == "gate-v1"
                && wait["obligations"]["receipt"]
                    == json!({
                        "bindings":["wait_id","revision","repository","base","head"],
                        "evidence":{"accepted_oid":"string","base_oid":"string","operation_id":"string",
                                    "published_oid":"string","verification":"string","verified_oid":"string"},
                        "attestations":["branch:land"]
                    })
                && handler["pin"]["path"] == json!(pin_path)
                && handler["argv"] == json!([pin_path])
                && broker["pin"] == handler["pin"]
                && broker["recoverable"] == true
                && broker["argv"] == json!([pin_path, Path::new("--reconcile")])
                && handler["cwd"] == json!(pin_path.parent())
                && broker["cwd"] == handler["cwd"],
            "wait does not bind the pinned verified-local landing policy and repository",
        )?;
        let pin_copy = dir.join(&pin_rel);
        require(
            pin_copy.canonicalize()? == pin_copy
                && format!("sha256:{}", archive::hash(regular(&pin_copy)?)?) == pin,
            "local landing pin bytes changed or are linked",
        )?;
        oid(context, "head_oid")?;
        let verification =
            digest(&json!(context["verify"].as_str().ok_or_else(
                || invalid("missing pinned verification command")
            )?))?;
        let bindings = json!({"wait_id":id,"revision":revision,"repository":repo.git_common_dir,"base":text(context,"base")?,"head":text(context,"head")?});
        let mut trusted_context = context.clone();
        trusted_context["operation_dir"] = json!(tracker.join("checks/operations").join(id));
        let mut proof = json!({"context":trusted_context,"bindings":bindings,"definition":text(&wait,"definition_fingerprint")?,"issue":issue});
        // The legacy broker hashes canonical JSON (sorted keys, compact UTF-8).
        proof.sort_all_objects();
        let identity = digest(&proof)?;

        let mut stmt = db.prepare(
            "SELECT result_id,attempt_id,finished_at,snapshot FROM gate_result WHERE wait_id=?1",
        )?;
        let mut rows = stmt.query([id])?;
        let snapshot = rows
            .next()?
            .ok_or_else(|| invalid("missing durable gate result"))?;
        let (result, attempt, finished_at, result_raw): (String, String, String, String) = (
            snapshot.get(0)?,
            snapshot.get(1)?,
            snapshot.get(2)?,
            snapshot.get(3)?,
        );
        require(
            rows.next()?.is_none(),
            "ambiguous gate result for publication wait",
        )?;
        let outcome: Value = serde_json::from_str(&result_raw)?;
        let observation = &outcome["evidence"]["observation"];
        require(
            outcome["accepted"] == wait
                && outcome["wait_id"] == id
                && outcome["result_id"] == result
                && outcome["attempt_id"] == attempt
                && outcome["finished_at"] == finished_at
                && outcome["evidence"]["kind"] == "observation"
                && observation["protocol"] == "gate-v1",
            "gate result does not bind the accepted wait and attempt",
        )?;
        let record: GateResultRecord = serde_json::from_str(&result_raw)?;
        let (WaitPayload::Gated { gate }, GateEvidence::Observation { observation: typed }) =
            (&record.accepted.payload, record.evidence)
        else {
            return Err(invalid(
                "publication result must be an observation of a gated wait",
            ));
        };
        gate.validate()?;
        trk_core::receipt::validate(
            &typed,
            &record.accepted,
            gate,
            &attempt,
            &record.attestations,
        )
        .map_err(|e| invalid(format!("invalid publication receipt: {e}")))?;
        typed
            .validate(&gate.display)
            .map_err(|e| invalid(e.to_string()))?;
        let mut stmt = db.prepare("SELECT seq,payload FROM event WHERE issue_id=?1 AND op='note' AND json_extract(payload,'$.gate_attempt.wait_id')=?2")?;
        let (attempt_seq, reservation, reservation_hash) = exact_rows(
            stmt.query_map([issue.as_str(), id], |r| Ok((r.get(0)?, r.get(1)?)))?,
            "gate attempt reservation",
        )?;
        require(
            attempt_seq > revision
                && reservation["gate_attempt"]["attempt_id"] == attempt
                && reservation["gate_attempt"]["started_at"] == outcome["started_at"],
            "gate attempt reservation differs from result",
        )?;
        let mut stmt = db.prepare("SELECT seq,payload FROM event WHERE issue_id=?1 AND op='note' AND json_extract(payload,'$.gate_disposition.result_id')=?2")?;
        let (disposition_seq, event, disposition_hash) = exact_rows(
            stmt.query_map([&issue, &result], |r| Ok((r.get(0)?, r.get(1)?)))?,
            "durable gate disposition",
        )?;
        require(
            disposition_seq > attempt_seq
                && event["gate_disposition"]["disposition"] == disposition,
            "gate result was not disposed as required",
        )?;
        if disposition == "woken" {
            let restored = event["gate_disposition"]["claim"]
                .as_i64()
                .ok_or_else(|| invalid("missing restored claim"))?;
            require(db.query_row("SELECT EXISTS(SELECT 1 FROM claim WHERE id=?1 AND issue_id=?2 AND released_at IS NOT NULL)", rusqlite::params![restored,issue], |r| r.get::<_,bool>(0))?, "disposition does not name a released restoration claim")?;
        }
        let evidence = json!({"issue":issue,"close_reason":close,"bindings":bindings,"accepted_oid":context["head_oid"],
            "accepted_sha256":hash(raw.as_bytes()),"pin":pin,"identity":identity,"verification":verification,
            "attempt":attempt,"attempt_event":attempt_seq,"attempt_sha256":reservation_hash,
            "result":result,"result_sha256":hash(result_raw.as_bytes()),"observation":observation,
            "disposition":disposition,"disposition_event":disposition_seq,"disposition_sha256":disposition_hash});
        Ok(Self {
            wait,
            issue,
            revision,
            disposition_seq,
            bindings,
            identity,
            verification,
            evidence,
            observation: observation.clone(),
            attestations: outcome["attestations"].clone(),
        })
    }
    fn facts(&self, stage: &str, base: &Value, verified: &Value, published: &Value) -> bool {
        self.observation["facts"]
            == json!({
                "stage":{"type":"string","value":stage}, "base_oid":{"type":"string","value":base},
                "verified_oid":{"type":"string","value":verified}, "published_oid":{"type":"string","value":published}
            })
    }
}

struct Operation {
    journal: Value,
    shape: Value,
    _lock: File,
}

impl Operation {
    fn read(dir: &Path, journal: bool) -> Result<Self> {
        let meta = dir.symlink_metadata()?;
        require(
            meta.is_dir() && dir.canonicalize()? == dir,
            "publication directory is linked or not a directory",
        )?;
        let entries = super::runtime::children(dir)?;
        let lock_path = dir.join("operation.lock");
        let path = dir.join("operation.json");
        require(
            if journal {
                entries == [path.clone(), lock_path.clone()]
            } else {
                entries == [lock_path.clone()]
            },
            "unexpected publication directory contents",
        )?;
        let lock = File::open(regular(&lock_path)?)?;
        require(
            lock.metadata()?.len() == 0,
            "unexpected publication lock contents",
        )?;
        lock.try_lock_shared()
            .map_err(|_| invalid("publication operation is locked"))?;
        let file = |path: &Path| -> Result<Value> {
            Ok(
                json!({"mode":regular(path)?.symlink_metadata()?.mode(),"sha256":archive::hash(path)?}),
            )
        };
        let mut shape = json!({"mode":meta.mode(),"operation.lock":file(&lock_path)?});
        let value = if journal {
            let bytes = fs::read(regular(&path)?)?;
            shape["operation.json"] =
                json!({"mode":path.symlink_metadata()?.mode(),"sha256":hash(&bytes)});
            serde_json::from_slice(&bytes)?
        } else {
            Value::Null
        };
        Ok(Self {
            journal: value,
            shape,
            _lock: lock,
        })
    }

    fn verified(&self, history: &History, stage: &str) -> Result<(&str, String, String)> {
        let j = &self.journal;
        let id = text(j, "operation_id")?;
        require(
            uuid::Uuid::parse_str(id).is_ok()
                && j["identity"] == history.identity
                && j["stage"] == stage
                && j["accepted_oid"] == history.wait["context"]["head_oid"]
                && j["verification"] == history.verification
                && j["verification_result"] == 0
                && j["verification_valid"] == true
                && j["combined_oid"] == j["verified_oid"],
            "journal does not bind the verified operation",
        )?;
        Ok((id, oid(j, "base_oid")?, oid(j, "verified_oid")?))
    }
}

struct Git<'a> {
    repo: &'a Checkout,
    base: String,
    tip: String,
    reflog: Vec<u8>,
}

impl<'a> Git<'a> {
    fn run(repo: &Checkout, args: &[&str]) -> Result<Output> {
        let mut command = Command::new("git");
        for (key, _) in
            std::env::vars_os().filter(|(key, _)| key.as_encoded_bytes().starts_with(b"GIT_"))
        {
            command.env_remove(key);
        }
        Ok(command
            .envs([
                ("GIT_OPTIONAL_LOCKS", "0"),
                ("GIT_NO_REPLACE_OBJECTS", "1"),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_TERMINAL_PROMPT", "0"),
            ])
            .current_dir(&repo.primary_root)
            .args([
                "--no-optional-locks",
                "--git-dir",
                &repo.git_common_dir,
                "--work-tree",
                &repo.primary_root,
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .output()?)
    }

    fn read(repo: &Checkout, args: &[&str]) -> Result<Vec<u8>> {
        let output = Self::run(repo, args)?;
        require(
            output.status.success() && output.stderr.is_empty(),
            &format!("cannot establish Git evidence: git {}", args.join(" ")),
        )?;
        Ok(output.stdout)
    }

    fn open(repo: &'a Checkout, base: &str) -> Result<Self> {
        let reference = format!("refs/heads/{base}");
        Self::read(repo, &["check-ref-format", &reference])?;
        require(
            Self::read(repo, &["symbolic-ref", "HEAD"])? == format!("{reference}\n").as_bytes()
                && Self::read(repo, &["rev-parse", "--is-shallow-repository"])? == b"false\n",
            "primary checkout is not on the complete bound base",
        )?;
        let common = Path::new(&repo.git_common_dir);
        for name in [
            "HEAD.lock",
            "index.lock",
            "packed-refs.lock",
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "REBASE_HEAD",
            "rebase-apply",
            "rebase-merge",
            "sequencer",
            "info/grafts",
        ] {
            absent(&common.join(name))?;
        }
        absent(&common.join(format!("{reference}.lock")))?;
        let filters = Self::run(
            repo,
            &["config", "--name-only", "--get-regexp", "^filter\\."],
        )?;
        require(
            filters.status.code() == Some(1) && filters.stderr.is_empty(),
            "cannot inspect checkout with configured filters",
        )?;
        let index = Self::read(repo, &["ls-files", "-v", "--stage", "-z"])?;
        require(
            index
                .split(|b| *b == 0)
                .filter(|e| !e.is_empty())
                .all(|e| e.starts_with(b"H ") && !e.starts_with(b"H 160000 ")),
            "cannot check index with hidden, conflicted or submodule entries",
        )?;
        require(
            Self::read(
                repo,
                &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            )?
            .is_empty(),
            "primary index or checkout has unresolved effects",
        )?;
        let tip = String::from_utf8(Self::read(
            repo,
            &["rev-parse", "--verify", &format!("{reference}^{{commit}}")],
        )?)
        .map_err(|_| invalid("non-UTF-8 Git OID"))?
        .trim()
        .to_owned();
        let path = common.join("logs").join(&reference);
        require(
            path.canonicalize()? == path,
            "base reflog may not be linked",
        )?;
        let reflog = fs::read(regular(&path)?)?;
        let last = reflog
            .strip_suffix(b"\n")
            .unwrap_or(&reflog)
            .rsplit(|b| *b == b'\n')
            .next();
        require(
            last.and_then(|line| line.split(|b| *b == b' ').nth(1)) == Some(tip.as_bytes()),
            "base reflog does not end at the checked-out tip",
        )?;
        Ok(Self {
            repo,
            base: base.to_owned(),
            tip,
            reflog,
        })
    }

    fn ancestor(&self, from: &str, to: &str) -> Result<bool> {
        let output = Self::run(self.repo, &["merge-base", "--is-ancestor", from, to])?;
        require(
            matches!(output.status.code(), Some(0 | 1)) && output.stderr.is_empty(),
            "cannot establish Git ancestry",
        )?;
        Ok(output.status.success())
    }

    fn contains_reflog_tip(&self, oid: &str) -> bool {
        self.reflog.split(|b| *b == b'\n').any(|line| {
            line.split(|b| *b == b' ')
                .take(2)
                .any(|value| value == oid.as_bytes())
        })
    }
}

fn absent(path: &Path) -> Result<()> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
        Ok(_) => Err(invalid(format!("unresolved Git state: {}", path.display()))),
    }
}

fn later_receipt(
    db: &Connection,
    dir: &Path,
    git: &Git<'_>,
    old: &History,
    prior: &str,
    old_operation: Option<&str>,
    id: &str,
) -> Result<Value> {
    let later = History::read(db, dir, git.repo, id, "passed")?;
    require(
        later.issue == old.issue
            && later.revision > old.disposition_seq
            && later.bindings["base"] == old.bindings["base"]
            && later.bindings["head"] == old.bindings["head"]
            && later.evidence["close_reason"] == "done",
        "later receipt is not an independent delivery of the issue on its bound base",
    )?;
    let operation = Operation::read(&dir.join("checks/operations").join(id), true)?;
    let (operation_id, base, verified) = operation.verified(&later, "published")?;
    let j = &operation.journal;
    let attestation = &later.attestations["branch:land"];
    let mut attest = serde_json::Map::new();
    for key in [
        "accepted_oid",
        "base_oid",
        "verified_oid",
        "published_oid",
        "operation_id",
        "verification",
    ] {
        attest.insert(key.to_owned(), j[key].clone());
    }
    require(
        old_operation != Some(operation_id)
            && j["error"].is_null()
            && j["published_oid"] == verified
            && later.observation["outcome"] == "satisfied"
            && later.facts(
                "published",
                &json!(base),
                &json!(verified),
                &json!(verified),
            )
            && attestation["evidence"] == json!(attest)
            && attestation["operation"]
                == json!({"id":operation_id,"stage":"published","identity":later.identity,"verification_result":0}),
        "later receipt, attestation and published journal do not independently agree",
    )?;
    require(
        git.ancestor(prior, &verified)?
            && git.ancestor(text(j, "accepted_oid")?, &verified)?
            && git.ancestor(&base, &verified)?
            && git.ancestor(&verified, &git.tip)?,
        "later verified delivery does not contain the prior revision on the bound base",
    )?;
    Ok(
        json!({"history":later.evidence,"journal":j,"directory":operation.shape,"attestation":attestation}),
    )
}

fn effect_notes(db: &Connection, old: &History, notes: &[i64], before: i64) -> Result<Vec<Value>> {
    let mut seen = BTreeSet::new();
    let mut found = Vec::new();
    let mut own = false;
    for &seq in notes {
        require(
            seq > old.disposition_seq && seq < before && seen.insert(seq),
            "effect notes must be distinct and contemporaneous with the failure",
        )?;
        let (issue, actor, at, raw): (String, String, String, String) = db.query_row(
            "SELECT issue_id,actor,at,payload FROM event WHERE seq=?1 AND op='note'",
            [seq],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )?;
        let payload: Value = serde_json::from_str(&raw)?;
        text(&payload, "body")?;
        require(
            payload["gate_disposition"].is_null() && payload["gate_attempt"].is_null(),
            "effect notes cannot be gate bookkeeping",
        )?;
        own |= issue == old.issue;
        found.push(json!({"seq":seq,"issue":issue,"actor":actor,"at":at,"payload":payload,"sha256":hash(raw.as_bytes())}));
    }
    require(
        own,
        "include a contemporaneous checkout-effect note on the affected issue",
    )?;
    Ok(found)
}

impl Entry {
    pub(super) fn inspect(
        &self,
        db: &Connection,
        tracker: &Path,
        checkout: Option<&Checkout>,
    ) -> Result<(bool, Value)> {
        let repo = checkout
            .ok_or_else(|| invalid("publication review requires the bound Git checkout"))?;
        let old = History::read(db, tracker, repo, &self.wait_id, "woken")?;
        let summary = text(&old.observation, "summary")?;
        require(
            old.observation["outcome"] == "needs_attention"
                && old.observation["receipt"].is_null()
                && old.attestations
                    == json!({"branch:land":{"error":summary,"facts":old.observation["facts"]}}),
            "old result is not an attributable receipt-free broker failure",
        )?;
        let git = Git::open(repo, text(&old.bindings, "base")?)?;
        let op_dir = tracker.join("checks/operations").join(&self.wait_id);
        let pre = self.disposition == Disposition::PreJournalStop;
        let operation = Operation::read(&op_dir, !pre)?;
        let mut later = Value::Null;
        let mut notes = Vec::new();
        let mut abandonment = Value::Null;
        if pre {
            require(
                summary == format!("Dirty index or worktree: {}", repo.primary_root)
                    && old.facts("blocked", &Value::Null, &Value::Null, &Value::Null)
                    && self.effect_notes.is_empty(),
                "not a pre-journal dirty-primary stop",
            )?;
            let id = self
                .later_wait_id
                .as_deref()
                .ok_or_else(|| invalid("pre-journal stop needs a later independent receipt"))?;
            later = later_receipt(
                db,
                tracker,
                &git,
                &old,
                text(&old.evidence, "accepted_oid")?,
                None,
                id,
            )?;
        } else {
            let (id, base, verified) = operation.verified(&old, "publishing")?;
            let j = &operation.journal;
            require(
                j["published_oid"].is_null()
                    && j["error"] == summary
                    && old.facts("publishing", &json!(base), &json!(verified), &Value::Null)
                    && git.ancestor(text(&old.evidence, "accepted_oid")?, &verified)?
                    && git.ancestor(&base, &verified)?
                    && git.ancestor(&base, &git.tip)?
                    && !git.contains_reflog_tip(&verified),
                "cannot attribute a non-published verified journal",
            )?;
            let locks = j["owned_locks"]
                .as_array()
                .ok_or_else(|| invalid("missing historical Git lock identities"))?;
            require(
                locks.len() == 2
                    && ["HEAD.lock", "index.lock"]
                        .iter()
                        .zip(locks)
                        .all(|(name, lock)| {
                            lock["path"] == json!(Path::new(&repo.git_common_dir).join(name))
                                && lock["device"].as_u64().is_some()
                                && lock["inode"].as_u64().is_some_and(|i| i > 0)
                        }),
                "journal does not bind the expected historical Git locks",
            )?;
            if self.disposition == Disposition::SupersededFailure {
                require(
                    summary == "Primary checkout changed during publication",
                    "not the supported partial-checkout failure",
                )?;
                require(
                    self.effect_notes.len() >= 2,
                    "superseded failure needs both incident and repair evidence",
                )?;
                let replacement = self.later_wait_id.as_deref().ok_or_else(|| {
                    invalid("superseded failure needs a later independent receipt")
                })?;
                later = later_receipt(db, tracker, &git, &old, &verified, Some(id), replacement)?;
                notes = effect_notes(
                    db,
                    &old,
                    &self.effect_notes,
                    later["history"]["bindings"]["revision"]
                        .as_i64()
                        .ok_or_else(|| invalid("missing later publication revision"))?,
                )?;
            } else {
                require(
                    self.later_wait_id.is_none()
                        && summary.starts_with("Git read-tree: error: Entry ")
                        && summary.ends_with(" not uptodate. Cannot merge.")
                        && !git.ancestor(&verified, &git.tip)?
                        && old.evidence["close_reason"] == "abandoned",
                    "not an explicitly abandoned pre-ref read-tree failure",
                )?;
                require(!db.query_row("SELECT EXISTS(SELECT 1 FROM accepted_wait w LEFT JOIN gate_result g USING(wait_id)
                    WHERE w.issue_id=?1 AND (w.revision>?2 OR json_type(g.snapshot,'$.evidence.observation.receipt')='object'))", rusqlite::params![old.issue, old.revision], |r| r.get::<_,bool>(0))?, "abandoned attempt has another delivery or later wait")?;
                let mut stmt = db.prepare(
                    "SELECT seq,payload FROM event WHERE issue_id=?1 AND op='close' AND seq>?2",
                )?;
                let (seq, event, sha256) = exact_rows(
                    stmt.query_map(rusqlite::params![old.issue, old.disposition_seq], |r| {
                        Ok((r.get(0)?, r.get(1)?))
                    })?,
                    "abandonment event",
                )?;
                require(
                    event["reason"] == "abandoned",
                    "close event does not explicitly abandon delivery",
                )?;
                notes = effect_notes(db, &old, &self.effect_notes, seq)?;
                abandonment = json!({"seq":seq,"payload":event,"sha256":sha256});
            }
        }
        let evidence = json!({"source":self.source,"tracker":tracker,"repository":repo,"disposition":self.disposition,
            "operation":operation.shape,"journal":operation.journal,"history":old.evidence,"effect_notes":notes,
            "abandonment":abandonment,"later_delivery":later,
            "git":{"base":git.base,"tip":git.tip,"reflog_sha256":hash(&git.reflog),"primary":"clean"}});
        let sha256 = digest(&evidence)?;
        let admitted = self.evidence_sha256.as_deref() == Some(&sha256);
        Ok((
            admitted,
            json!({"review":self,"evidence":evidence,"evidence_sha256":sha256,
            "disposition":if admitted {"archived_terminal_failure"} else {"unapproved_or_changed"}}),
        ))
    }
}
