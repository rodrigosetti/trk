-- trk installation schema. Project databases are separate import sources.
-- One kind of issue, four states: open, claimed, waiting, closed.
-- Connection pragmas (set on every open, not here): journal_mode=WAL,
-- synchronous=NORMAL, foreign_keys=ON, busy_timeout=5000.

-- ============================================================
-- Actors
-- ============================================================

CREATE TABLE harness (
  name        TEXT PRIMARY KEY            -- 'claude-code', 'codex', ...
              CHECK (name GLOB '[a-z]*' AND name NOT GLOB '*[^a-z0-9-]*')
);

CREATE TABLE actor (
  id            TEXT PRIMARY KEY,         -- 'human:<email>' | 'agent:<harness>:<session>'
  kind          TEXT NOT NULL CHECK (kind IN ('human', 'agent')),
  harness       TEXT REFERENCES harness(name),
  on_behalf_of  TEXT REFERENCES actor(id),
  first_seen    TEXT NOT NULL,
  meta          TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(meta)),
  CHECK (
    (kind = 'human' AND harness IS NULL AND id GLOB 'human:?*')
    OR
    (kind = 'agent' AND harness IS NOT NULL AND id GLOB 'agent:' || harness || ':?*')
  )
);

-- ============================================================
-- Curated epics
-- ============================================================

CREATE TABLE epic (
  name         TEXT PRIMARY KEY
               CHECK (name GLOB '[a-z]*' AND name NOT GLOB '*[^a-z0-9-]*'),
  description  TEXT NOT NULL DEFAULT '',
  created_by   TEXT NOT NULL REFERENCES actor(id),
  created_at   TEXT NOT NULL,
  archived_at  TEXT
);

-- Resolved checkout metadata can change; the opaque ID cannot. Neither
-- display names nor remotes identify a local clone.
CREATE TABLE repository (
  id             TEXT PRIMARY KEY NOT NULL CHECK (length(id) > 0),
  primary_root   TEXT NOT NULL UNIQUE CHECK (length(primary_root) > 0),
  git_common_dir TEXT NOT NULL UNIQUE CHECK (length(git_common_dir) > 0),
  git_identity   TEXT NOT NULL UNIQUE CHECK (length(trim(git_identity)) > 0),
  label          TEXT,
  unavailable_since TEXT
);
CREATE TRIGGER repository_id_immutable BEFORE UPDATE OF id ON repository
WHEN OLD.id <> NEW.id
BEGIN SELECT RAISE(ABORT, 'repository identity is immutable'); END;

-- Offline import provenance. A source token binds exactly one snapshot.
-- Original evidence is opaque bytes, never a live command or authority.
CREATE TABLE import_source (
  token       TEXT PRIMARY KEY NOT NULL CHECK (length(token) > 0),
  fingerprint TEXT NOT NULL UNIQUE CHECK (length(fingerprint) > 0)
);
CREATE TABLE import_mapping (
  source_token    TEXT NOT NULL REFERENCES import_source(token),
  entity_kind     TEXT NOT NULL CHECK (length(entity_kind) > 0),
  old_key         TEXT NOT NULL CHECK (length(old_key) > 0),
  destination_key TEXT NOT NULL CHECK (length(destination_key) > 0),
  original        BLOB,
  -- Protect translated identity-bearing rows; shared entities such as actors
  -- and epics can be reconciled across multiple source namespaces.
  issue_id TEXT GENERATED ALWAYS AS (CASE WHEN entity_kind = 'issue' THEN destination_key END) REFERENCES issue(id),
  repository_id TEXT GENERATED ALWAYS AS (CASE WHEN entity_kind = 'repository' THEN destination_key END) REFERENCES repository(id),
  run_id TEXT GENERATED ALWAYS AS (CASE WHEN entity_kind = 'run' THEN destination_key END) REFERENCES run(id),
  claim_id INTEGER GENERATED ALWAYS AS (CASE WHEN entity_kind = 'claim' THEN destination_key END) REFERENCES claim(id),
  event_seq INTEGER GENERATED ALWAYS AS (CASE WHEN entity_kind = 'event' THEN destination_key END) REFERENCES event(seq),
  PRIMARY KEY (source_token, entity_kind, old_key)
);
CREATE INDEX import_by_destination ON import_mapping(entity_kind, destination_key);
CREATE INDEX import_by_old_key ON import_mapping(entity_kind, old_key);
CREATE UNIQUE INDEX import_issue ON import_mapping(issue_id) WHERE issue_id IS NOT NULL;
CREATE UNIQUE INDEX import_run ON import_mapping(run_id) WHERE run_id IS NOT NULL;
CREATE UNIQUE INDEX import_claim ON import_mapping(claim_id) WHERE claim_id IS NOT NULL;
CREATE UNIQUE INDEX import_event ON import_mapping(event_seq) WHERE event_seq IS NOT NULL;
CREATE INDEX import_repository ON import_mapping(repository_id) WHERE repository_id IS NOT NULL;
CREATE TRIGGER import_source_no_update BEFORE UPDATE ON import_source
BEGIN SELECT RAISE(ABORT, 'import sources are immutable'); END;
CREATE TRIGGER import_source_no_delete BEFORE DELETE ON import_source
BEGIN SELECT RAISE(ABORT, 'import sources are immutable'); END;
CREATE TRIGGER import_mapping_no_update BEFORE UPDATE ON import_mapping
BEGIN SELECT RAISE(ABORT, 'import mappings are immutable'); END;
CREATE TRIGGER import_mapping_no_delete BEFORE DELETE ON import_mapping
BEGIN SELECT RAISE(ABORT, 'import mappings are immutable'); END;

-- ============================================================
-- Issues
-- ============================================================

-- open    : nobody is working on it
-- claimed : exactly one active claim (enforced in core, both directions)
-- waiting : an accepted manual wait or named gate decides what happens next
-- closed  : done or abandoned
CREATE TABLE issue (
  id               TEXT PRIMARY KEY,
  repository_id    TEXT REFERENCES repository(id),
  state            TEXT NOT NULL DEFAULT 'open'
                   CHECK (state IN ('open', 'claimed', 'waiting', 'closed')),
  title            TEXT NOT NULL CHECK (length(title) > 0),
  description      TEXT NOT NULL DEFAULT '',
  content          TEXT CHECK (content IS NULL OR (json_valid(content) AND json_extract(content, '$.kind') IS 'fields')),
  priority         TEXT NOT NULL DEFAULT 'P2' CHECK (priority IN ('P0', 'P1', 'P2', 'P3')),
  difficulty       TEXT CHECK (difficulty IN ('small', 'standard', 'hard')),
  -- Legacy SQL fallback is inert: Ctx::create always supplies the configured type.
  type             TEXT NOT NULL DEFAULT 'code-change'   -- routes the issue to an agent
                   CHECK (length(trim(type)) > 0),
  tags             TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags) AND json_type(tags) = 'array'),
  close_reason     TEXT CHECK (close_reason IN ('done', 'abandoned')),
  blocker_mode     TEXT NOT NULL DEFAULT 'all' CHECK (blocker_mode IN ('all', 'any')),
  -- waiting
  waiting_reason   TEXT,
  waiting_on_pass  TEXT NOT NULL DEFAULT 'close' CHECK (waiting_on_pass IN ('close', 'wake')),
  check_interval   INTEGER,               -- seconds between checks
  next_check_at    TEXT,
  last_check_at    TEXT,
  wait_cwd         TEXT,                  -- where the check runs: the claim's worktree
  -- system
  created_by       TEXT NOT NULL REFERENCES actor(id),
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL,
  closed_at        TEXT,
  wake_count       INTEGER NOT NULL DEFAULT 0 CHECK (wake_count >= 0),
  epic             TEXT REFERENCES epic(name) ON UPDATE CASCADE,
  gc_collected_at  TEXT,
  CHECK ((state = 'closed') = (close_reason IS NOT NULL)),
  CHECK ((state = 'closed') = (closed_at IS NOT NULL)),
  CHECK (state = 'waiting' OR (waiting_reason IS NULL AND next_check_at IS NULL))
);
CREATE INDEX issue_state         ON issue(state);
CREATE INDEX issue_repository_state ON issue(repository_id, state);
CREATE INDEX issue_updated       ON issue(updated_at);
CREATE INDEX issue_due           ON issue(next_check_at) WHERE state = 'waiting';
CREATE INDEX issue_epic          ON issue(epic);
CREATE INDEX issue_gc_pending ON issue(closed_at, id)
  WHERE state = 'closed' AND gc_collected_at IS NULL;

-- src blocks dst: dst's blocker mode decides how many sources must be completed.
CREATE TABLE dep (
  src         TEXT NOT NULL REFERENCES issue(id),
  dst         TEXT NOT NULL REFERENCES issue(id),
  created_by  TEXT NOT NULL REFERENCES actor(id),
  created_at  TEXT NOT NULL,
  PRIMARY KEY (src, dst),
  CHECK (src <> dst)
);
CREATE INDEX dep_by_dst ON dep(dst);

-- Durable executions retain history when claims, leases and terminals change.
CREATE TABLE run (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  repository_id TEXT REFERENCES repository(id),
  primary_root TEXT,
  git_common_dir TEXT,
  git_identity TEXT,
  actor TEXT NOT NULL REFERENCES actor(id),
  harness TEXT,
  worktree TEXT,
  branch TEXT,
  worker TEXT,
  launch_intent TEXT,
  authority_generation INTEGER NOT NULL CHECK (authority_generation > 0),
  current_claim INTEGER NOT NULL REFERENCES claim(id),
  phase TEXT NOT NULL CHECK (phase IN ('reserved', 'launching', 'started', 'waiting', 'ended')),
  created_at TEXT NOT NULL,
  ended_at TEXT,
  outcome TEXT,
  host TEXT,
  launcher TEXT,
  terminal TEXT,
  resources_collected_at TEXT,
  CHECK ((repository_id IS NULL) = (primary_root IS NULL)
     AND (repository_id IS NULL) = (git_common_dir IS NULL)
     AND (repository_id IS NULL) = (git_identity IS NULL)),
  CHECK ((phase = 'ended') = (ended_at IS NOT NULL)),
  CHECK ((ended_at IS NULL) = (outcome IS NULL))
);
CREATE INDEX run_issue ON run(issue_id, created_at);
CREATE INDEX run_actor_live ON run(actor) WHERE ended_at IS NULL;
CREATE INDEX run_repository ON run(repository_id, ended_at);
CREATE TRIGGER run_checkout_immutable
BEFORE UPDATE OF issue_id, repository_id, primary_root, git_common_dir, git_identity ON run
BEGIN SELECT RAISE(ABORT, 'run checkout is immutable'); END;

CREATE TABLE claim (
  id              INTEGER PRIMARY KEY,
  issue_id        TEXT NOT NULL REFERENCES issue(id),
  actor           TEXT NOT NULL REFERENCES actor(id),
  claimed_at      TEXT NOT NULL,
  lease_until     TEXT,                   -- NULL = no expiry
  worktree        TEXT,                   -- absolute path of the checkout used, if any
  host            TEXT,                   -- machine the claim was made on
  agent           TEXT,                   -- agent definition name, for agent actors
  terminal        TEXT,                   -- launcher terminal name set by `trk run`
  released_at     TEXT,
  release_reason  TEXT CHECK (release_reason IN
                    ('closed', 'waiting', 'unclaimed', 'expired', 'stolen')),
  launcher        TEXT,
  run_id          TEXT REFERENCES run(id),
  authority_generation INTEGER,
  CHECK ((released_at IS NULL) = (release_reason IS NULL))
);
CREATE UNIQUE INDEX claim_one_active ON claim(issue_id) WHERE released_at IS NULL;
CREATE INDEX claim_active_lease ON claim(lease_until) WHERE released_at IS NULL;
CREATE INDEX claim_by_actor ON claim(actor, released_at);
CREATE INDEX claim_run ON claim(run_id, authority_generation);

-- Current links only; their history is in `set` events.
CREATE TABLE link (
  issue_id    TEXT NOT NULL REFERENCES issue(id),
  url         TEXT NOT NULL CHECK (length(url) > 0),
  label       TEXT,
  created_by  TEXT NOT NULL REFERENCES actor(id),
  created_at  TEXT NOT NULL,
  PRIMARY KEY (issue_id, url)
);

-- Append-only history. Notes are events with op = 'note'.
CREATE TABLE event (
  seq       INTEGER PRIMARY KEY,
  issue_id  TEXT REFERENCES issue(id),
  actor     TEXT NOT NULL REFERENCES actor(id),
  at        TEXT NOT NULL,                -- RFC 3339 UTC
  op        TEXT NOT NULL CHECK (op IN (
              'create', 'set', 'claim', 'release', 'wait', 'check', 'close',
              'reopen', 'dep_add', 'dep_rm', 'note', 'resume_chat',
              'epic_create', 'epic_rename', 'epic_archive')),
  payload   TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload)),
  -- Keep the attributed event as the single history record. Foreign keys
  -- protect both endpoints even after a detach and without any runs.
  previous_repository_id TEXT GENERATED ALWAYS AS (
    CASE WHEN op = 'set' THEN json_extract(payload, '$.changes.repository_id.from') END
  ) REFERENCES repository(id),
  repository_id TEXT GENERATED ALWAYS AS (
    CASE op WHEN 'create' THEN json_extract(payload, '$.repository_id')
            WHEN 'set' THEN json_extract(payload, '$.changes.repository_id.to') END
  ) REFERENCES repository(id)
);
CREATE INDEX event_by_issue ON event(issue_id, seq);
CREATE INDEX event_repository ON event(repository_id) WHERE repository_id IS NOT NULL;
CREATE INDEX event_previous_repository ON event(previous_repository_id) WHERE previous_repository_id IS NOT NULL;

CREATE TRIGGER event_no_update BEFORE UPDATE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER event_no_delete BEFORE DELETE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;

-- Issues are never deleted; they are closed.
CREATE TRIGGER issue_no_delete BEFORE DELETE ON issue
BEGIN SELECT RAISE(ABORT, 'issues are closed, not deleted'); END;

-- At most one `trk check` runs at a time, so checks (merges above all) are serial.
CREATE TABLE check_lock (
  id          INTEGER PRIMARY KEY CHECK (id = 1),
  pid         INTEGER NOT NULL,
  host        TEXT,
  started_at  TEXT NOT NULL,
  pgid        INTEGER,
  current_issue_id TEXT,
  current_started_at TEXT,
  timeout_seconds INTEGER
);

-- Recent executions are a bounded journal, separate from append-only lifecycle events.
CREATE TABLE check_run (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  result TEXT NOT NULL CHECK (result IN ('passed', 'retry', 'woken', 'failed', 'skipped')),
  at TEXT NOT NULL,
  duration_ms INTEGER NOT NULL,
  exit INTEGER,
  timed_out INTEGER NOT NULL,
  output TEXT NOT NULL,
  output_truncated INTEGER NOT NULL,
  wake TEXT CHECK (wake IS NULL OR json_valid(wake))
);

-- Watchers remain visible between queue passes and do not own the queue lock.
CREATE TABLE check_watch (
  pid           INTEGER NOT NULL,
  host          TEXT NOT NULL DEFAULT '',
  started_at    TEXT NOT NULL,
  heartbeat_at  TEXT NOT NULL,
  pause_seconds INTEGER,
  last_pass_started_at TEXT,
  last_pass_finished_at TEXT,
  next_pass_at TEXT,
  current_issue_id TEXT,
  current_started_at TEXT,
  PRIMARY KEY (pid, host)
);

-- Desired queue enablement is independent of manually started watchers.
CREATE TABLE queue_setting (
  id       INTEGER PRIMARY KEY CHECK (id = 1),
  enabled  INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
  set_by   TEXT REFERENCES actor(id),
  set_at   TEXT,
  CHECK ((set_by IS NULL) = (set_at IS NULL))
);
INSERT INTO queue_setting (id) VALUES (1);

-- Destructive GC effects hold only this issue-scoped reservation, not a transaction.
CREATE TABLE gc_reservation (
  issue_id TEXT PRIMARY KEY REFERENCES issue(id),
  lock_id  INTEGER NOT NULL CHECK (lock_id = 1)
           REFERENCES check_lock(id) ON DELETE CASCADE
);

CREATE TRIGGER issue_gc_reserved BEFORE UPDATE OF state ON issue
WHEN OLD.state = 'closed' AND NEW.state <> 'closed'
  AND EXISTS (SELECT 1 FROM gc_reservation WHERE issue_id = OLD.id)
BEGIN SELECT RAISE(ABORT, 'issue garbage collection is running; retry after it finishes'); END;

CREATE TRIGGER issue_gc_reopen AFTER UPDATE OF state ON issue
WHEN OLD.state = 'closed' AND NEW.state <> 'closed'
BEGIN UPDATE issue SET gc_collected_at = NULL WHERE id = NEW.id; END;

-- ============================================================
-- Full-text search (title, description, notes)
-- ============================================================

CREATE VIRTUAL TABLE search USING fts5(
  issue_id UNINDEXED, source UNINDEXED, body,
  tokenize = 'porter unicode61'
);

CREATE TRIGGER issue_fts_insert AFTER INSERT ON issue BEGIN
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.id, 'issue', NEW.title || ' ' || NEW.description);
END;
CREATE TRIGGER issue_fts_update AFTER UPDATE OF title, description ON issue
WHEN OLD.title IS NOT NEW.title OR OLD.description IS NOT NEW.description BEGIN
  DELETE FROM search WHERE issue_id = NEW.id AND source = 'issue';
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.id, 'issue', NEW.title || ' ' || NEW.description);
END;
CREATE TRIGGER note_fts_insert AFTER INSERT ON event WHEN NEW.op = 'note' BEGIN
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.issue_id, 'note', json_extract(NEW.payload, '$.body'));
END;

-- ============================================================
-- Views
-- ============================================================

CREATE VIEW note AS
SELECT seq, issue_id, actor, at,
       json_extract(payload, '$.body')   AS body,
       json_extract(payload, '$.amends') AS amends
FROM event WHERE op = 'note';

CREATE VIEW active_claim AS
SELECT * FROM claim WHERE released_at IS NULL;

CREATE VIEW issue_view AS
SELECT i.*, c.actor AS claimant, c.lease_until
FROM issue i
LEFT JOIN active_claim c ON c.issue_id = i.id;

-- Open and its incoming blocker mode is satisfied by completed blockers.
CREATE VIEW ready AS
SELECT i.* FROM issue i
WHERE i.state = 'open'
  AND (
    NOT EXISTS (
      SELECT 1 FROM dep d JOIN issue b ON b.id = d.src
      WHERE d.dst = i.id AND (b.state <> 'closed' OR b.close_reason IS NOT 'done')
    )
    OR (i.blocker_mode = 'any' AND EXISTS (
      SELECT 1 FROM dep d JOIN issue b ON b.id = d.src
      WHERE d.dst = i.id AND b.state = 'closed' AND b.close_reason = 'done'
    ))
  );

-- Observed queue supervisor and durable most recent runner failure.
CREATE TABLE queue_supervisor (
  id           INTEGER PRIMARY KEY CHECK (id = 1),
  supervisor   TEXT CHECK (supervisor IS NULL OR json_valid(supervisor)),
  last_failure TEXT CHECK (last_failure IS NULL OR json_valid(last_failure)),
  watch_pause  TEXT NOT NULL DEFAULT '30s',
  watch_no_gc  INTEGER NOT NULL DEFAULT 0 CHECK (watch_no_gc IN (0, 1))
);
INSERT INTO queue_supervisor (id) VALUES (1);

-- Worker slots follow durable runs through waits and proven restorations.
CREATE TABLE worker_attempt (
  id         TEXT PRIMARY KEY,
  worker     TEXT NOT NULL,
  issue      TEXT NOT NULL REFERENCES issue(id),
  actor      TEXT NOT NULL REFERENCES actor(id),
  claim      INTEGER NOT NULL REFERENCES claim(id),
  phase      TEXT NOT NULL CHECK (phase IN ('reserved', 'launching', 'started', 'ended')),
  pid        INTEGER NOT NULL CHECK (pid > 0),
  host       TEXT,
  created_at TEXT NOT NULL,
  run_id     TEXT REFERENCES run(id)
);
CREATE UNIQUE INDEX worker_attempt_outstanding_issue
  ON worker_attempt(issue) WHERE phase <> 'ended';
CREATE INDEX worker_attempt_outstanding_worker
  ON worker_attempt(worker) WHERE phase <> 'ended';
CREATE INDEX worker_attempt_by_claim ON worker_attempt(claim);
CREATE INDEX worker_attempt_run ON worker_attempt(run_id);

CREATE TRIGGER worker_attempt_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state IN ('open', 'closed')
BEGIN
  UPDATE worker_attempt SET phase = 'ended'
  WHERE issue = NEW.id AND phase <> 'ended';
END;

CREATE TRIGGER worker_attempt_claim_end AFTER UPDATE OF released_at ON claim
WHEN NEW.released_at IS NOT NULL AND NEW.release_reason <> 'waiting'
BEGIN
  UPDATE worker_attempt SET phase = 'ended'
  WHERE claim = NEW.id AND phase <> 'ended';
END;

CREATE TRIGGER worker_attempt_claim_restore AFTER INSERT ON claim
WHEN NEW.run_id IS NOT NULL
BEGIN
  UPDATE worker_attempt SET claim = NEW.id, phase = 'started'
  WHERE run_id = NEW.run_id AND phase <> 'ended';
END;

-- Worker opt-in is independent of queue enablement and survives configuration removal.
CREATE TABLE worker_setting (
  name         TEXT PRIMARY KEY,
  enabled      INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
  set_by       TEXT REFERENCES actor(id),
  set_at       TEXT,
  last_failure TEXT CHECK (last_failure IS NULL OR json_valid(last_failure)),
  last_dispatch TEXT CHECK (last_dispatch IS NULL OR json_valid(last_dispatch)),
  CHECK ((set_by IS NULL) = (set_at IS NULL))
);

-- Each worker owns its destination, not the shared supervisor or starting pane.
CREATE TABLE worker_rex_destination (
  worker      TEXT PRIMARY KEY,
  target      TEXT NOT NULL CHECK (json_valid(target)),
  set_by      TEXT NOT NULL REFERENCES actor(id),
  set_at      TEXT NOT NULL
);

CREATE TRIGGER run_claim_release AFTER UPDATE OF released_at ON claim
WHEN NEW.run_id IS NOT NULL AND NEW.released_at IS NOT NULL
BEGIN
  UPDATE run SET
    phase = CASE WHEN NEW.release_reason = 'waiting' THEN 'waiting' ELSE 'ended' END,
    ended_at = CASE WHEN NEW.release_reason = 'waiting' THEN NULL ELSE NEW.released_at END,
    outcome = CASE WHEN NEW.release_reason = 'waiting' THEN NULL
      WHEN NEW.release_reason = 'unclaimed' THEN 'released'
      WHEN NEW.release_reason = 'closed' THEN coalesce((SELECT close_reason FROM issue WHERE id = NEW.issue_id), 'closed')
      ELSE NEW.release_reason END
  WHERE id = NEW.run_id AND current_claim = NEW.id AND ended_at IS NULL;
END;
CREATE TRIGGER run_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state = 'closed' OR (OLD.state = 'waiting' AND NEW.state = 'open')
BEGIN
  UPDATE run SET phase = 'ended', ended_at = NEW.updated_at,
    outcome = CASE WHEN NEW.state = 'closed' THEN NEW.close_reason ELSE 'reopened' END
  WHERE issue_id = NEW.id AND ended_at IS NULL;
END;
CREATE TRIGGER run_worker_end AFTER UPDATE OF ended_at ON run
WHEN NEW.ended_at IS NOT NULL
BEGIN
  UPDATE worker_attempt SET phase = 'ended' WHERE run_id = NEW.id AND phase <> 'ended';
END;

-- A pending project binding is retained even when its creator's outcome is unknown.
CREATE TABLE rex_binding (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  endpoint TEXT NOT NULL,
  host_id TEXT NOT NULL,
  instance_id TEXT NOT NULL,
  owner_run TEXT NOT NULL REFERENCES run(id),
  session_id TEXT
);

-- One immutable external launch attempt and one admission per durable run.
CREATE TABLE rex_run (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  endpoint TEXT NOT NULL,
  host_id TEXT NOT NULL,
  instance_id TEXT NOT NULL,
  session_id TEXT NOT NULL,
  cwd TEXT NOT NULL,
  window_id TEXT,
  block_id TEXT,
  registered INTEGER NOT NULL DEFAULT 0 CHECK (registered IN (0, 1)),
  CHECK (registered = 0 OR block_id IS NOT NULL)
);

-- Only new launch admissions can bind their original supervisor process.
-- Migration deliberately grants no recovery authority to preexisting runs.
CREATE TABLE run_session (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  pid INTEGER CHECK (pid > 0),
  birth TEXT CHECK (length(birth) > 0),
  host TEXT CHECK (length(host) > 0),
  revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1)),
  CHECK ((pid IS NULL) = (birth IS NULL) AND (pid IS NULL) = (host IS NULL))
);

-- Only expiry of a confirmed started session retains recovery authority.
CREATE TRIGGER run_session_end AFTER UPDATE OF ended_at ON run
WHEN NEW.ended_at IS NOT NULL
  AND (NEW.outcome <> 'expired' OR OLD.phase <> 'started')
BEGIN
  UPDATE run_session SET revoked = 1 WHERE run_id = NEW.id;
END;

-- Another owner supersedes the original session even without a replacement run.
CREATE TRIGGER run_session_replacement AFTER INSERT ON claim
BEGIN
  UPDATE run_session SET revoked = 1
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.issue_id)
    AND run_id IS NOT NEW.run_id;
END;

-- Closing an expired run must revoke it even though its ended_at is unchanged.
CREATE TRIGGER run_session_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state = 'closed' OR (OLD.state IN ('waiting', 'closed') AND NEW.state = 'open')
BEGIN
  UPDATE run_session SET revoked = 1
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.id);
END;

-- Harness identity belongs to a durable run, never to an independent actor registry.
CREATE TABLE omp_run (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  project TEXT NOT NULL,
  conversation TEXT NOT NULL,
  cwd TEXT NOT NULL,
  file TEXT,
  instance TEXT,
  socket TEXT,
  server_instance TEXT,
  CHECK ((file IS NULL AND instance IS NULL AND socket IS NULL AND server_instance IS NULL)
      OR (file IS NOT NULL AND instance IS NOT NULL AND socket IS NOT NULL AND server_instance IS NOT NULL))
);

-- Superseded harness processes cannot regain authority by replaying a callback.
CREATE TABLE omp_instance (
  run_id TEXT NOT NULL REFERENCES omp_run(run_id),
  instance TEXT NOT NULL,
  PRIMARY KEY (run_id, instance)
);

-- One harness-neutral ledger. Staged launch intent has no execution grant yet.
CREATE TABLE run_host_preparation (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  qualification TEXT NOT NULL CHECK (json_valid(qualification)),
  pid INTEGER NOT NULL CHECK (pid > 0),
  birth TEXT NOT NULL CHECK (length(birth) > 0),
  host TEXT NOT NULL CHECK (length(host) > 0)
);
CREATE TRIGGER run_host_preparation_immutable BEFORE UPDATE ON run_host_preparation
BEGIN
  SELECT RAISE(ABORT, 'host preparation is immutable');
END;
CREATE TABLE run_host (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  instance_id TEXT NOT NULL UNIQUE,
  binding TEXT NOT NULL CHECK (json_valid(binding)),
  registered_at TEXT NOT NULL
);
CREATE TABLE run_inbox (
  message_id TEXT PRIMARY KEY,
  run_id TEXT NOT NULL REFERENCES run(id),
  generation INTEGER NOT NULL CHECK (generation > 0),
  instance_id TEXT,
  source TEXT NOT NULL CHECK (length(source) > 0),
  actor TEXT NOT NULL REFERENCES actor(id),
  text TEXT NOT NULL CHECK (length(text) > 0),
  state TEXT NOT NULL CHECK (state IN ('staged', 'queued', 'acknowledged', 'completed', 'uncertain', 'revoked')),
  created_at TEXT NOT NULL,
  acknowledged_at TEXT,
  settled_at TEXT,
  reason TEXT,
  CHECK (state <> 'staged' OR instance_id IS NULL),
  CHECK (state NOT IN ('queued', 'acknowledged', 'completed', 'uncertain') OR instance_id IS NOT NULL)
);
CREATE INDEX run_inbox_pending ON run_inbox(run_id, state);
CREATE TRIGGER run_inbox_identity BEFORE UPDATE ON run_inbox
WHEN NEW.message_id <> OLD.message_id OR NEW.run_id <> OLD.run_id
  OR NEW.generation <> OLD.generation OR NEW.source <> OLD.source
  OR NEW.actor <> OLD.actor OR NEW.text <> OLD.text
  OR (NEW.instance_id IS NOT OLD.instance_id AND NOT
      (OLD.state = 'staged' AND OLD.instance_id IS NULL AND NEW.state = 'queued' AND NEW.instance_id IS NOT NULL))
BEGIN
  SELECT RAISE(ABORT, 'inbox identity is immutable');
END;
CREATE TRIGGER run_inbox_claim_end AFTER UPDATE OF released_at ON claim
WHEN NEW.run_id IS NOT NULL AND NEW.released_at IS NOT NULL
BEGIN
  UPDATE run_inbox SET state = CASE WHEN state = 'acknowledged' THEN 'uncertain' ELSE 'revoked' END,
    settled_at = NEW.released_at, reason = NEW.release_reason
  WHERE run_id = NEW.run_id AND generation = NEW.authority_generation
    AND state IN ('staged', 'queued', 'acknowledged');
END;
CREATE TRIGGER run_inbox_generation AFTER UPDATE OF authority_generation, current_claim, ended_at ON run
WHEN NEW.authority_generation <> OLD.authority_generation OR NEW.current_claim <> OLD.current_claim OR NEW.ended_at IS NOT NULL
BEGIN
  UPDATE run_inbox SET state = CASE WHEN state = 'acknowledged' THEN 'uncertain' ELSE 'revoked' END,
    settled_at = coalesce(NEW.ended_at, (SELECT claimed_at FROM claim WHERE id = NEW.current_claim)),
    reason = 'run authority changed'
  WHERE run_id = NEW.id AND state IN ('staged', 'queued', 'acknowledged');
END;
CREATE TRIGGER run_inbox_replacement AFTER INSERT ON claim
BEGIN
  UPDATE run_inbox SET state = CASE WHEN state = 'acknowledged' THEN 'uncertain' ELSE 'revoked' END,
    settled_at = NEW.claimed_at, reason = 'claim replaced'
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.issue_id AND id IS NOT NEW.run_id)
    AND state IN ('staged', 'queued', 'acknowledged');
END;
CREATE TRIGGER run_inbox_host_changed AFTER UPDATE OF instance_id ON run_host
WHEN NEW.instance_id <> OLD.instance_id
BEGIN
  UPDATE run_inbox SET state = CASE WHEN state = 'acknowledged' THEN 'uncertain' ELSE 'revoked' END,
    settled_at = NEW.registered_at, reason = 'host instance replaced'
  WHERE run_id = NEW.run_id AND state IN ('staged', 'queued', 'acknowledged');
END;
CREATE TRIGGER run_inbox_session_revoked AFTER UPDATE OF revoked ON run_session
WHEN NEW.revoked = 1
BEGIN
  UPDATE run_inbox SET state = CASE WHEN state = 'acknowledged' THEN 'uncertain' ELSE 'revoked' END,
    reason = 'session revoked'
  WHERE run_id = NEW.run_id AND state IN ('staged', 'queued', 'acknowledged');
END;

-- Durable acceptance and observation snapshots (not execution telemetry).
CREATE TABLE accepted_wait (
  wait_id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  revision INTEGER NOT NULL,
  original_claim INTEGER REFERENCES claim(id),
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot)),
  UNIQUE(issue_id, revision)
);
CREATE INDEX accepted_wait_issue ON accepted_wait(issue_id, revision DESC);
CREATE TABLE gate_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES accepted_wait(wait_id),
  attempt_id TEXT NOT NULL UNIQUE,
  finished_at TEXT NOT NULL,
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot))
);
CREATE INDEX gate_result_wait ON gate_result(wait_id, finished_at DESC);
CREATE TABLE wait_delivery (
  event_id INTEGER PRIMARY KEY REFERENCES event(seq),
  claim_id INTEGER NOT NULL REFERENCES claim(id),
  cause TEXT NOT NULL CHECK (json_valid(cause)),
  status TEXT NOT NULL,
  detail TEXT NOT NULL
);
