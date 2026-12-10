-- Historical schema v25 fixture, not a relabeled current schema.
-- Source: git 9631a96597a02ce6ae5e8bb8d4532c0de795da3e, crates/trk-core/src/store.rs.
-- Exact SQL of migrations 1..25 in their original order; v26 (tags) excluded.
-- The final user_version pragma reproduces the migration runner bookkeeping.

-- Migration 1: schema_v1.sql
-- trk schema: one database per project, in <project>/.trk/trk.db.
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
-- Issues
-- ============================================================

-- open    : nobody is working on it
-- claimed : exactly one active claim (enforced in core, both directions)
-- waiting : the session ended; `waiting_check` decides what happens next
-- closed  : done or abandoned
CREATE TABLE issue (
  id               TEXT PRIMARY KEY,      -- '<prefix>-<base32>': 'orch-4kq'
  state            TEXT NOT NULL DEFAULT 'open'
                   CHECK (state IN ('open', 'claimed', 'waiting', 'closed')),
  title            TEXT NOT NULL CHECK (length(title) > 0),
  description      TEXT NOT NULL DEFAULT '',
  priority         TEXT NOT NULL DEFAULT 'P2' CHECK (priority IN ('P0', 'P1', 'P2', 'P3')),
  -- Legacy SQL fallback is inert: Ctx::create always supplies the configured type.
  type             TEXT NOT NULL DEFAULT 'code-change'   -- routes the issue to an agent
                   CHECK (length(trim(type)) > 0),
  close_reason     TEXT CHECK (close_reason IN ('done', 'abandoned')),
  -- waiting
  waiting_reason   TEXT,
  waiting_check    TEXT,                  -- sh command; NULL = waits on a human
  check_interval   INTEGER,               -- seconds between checks
  next_check_at    TEXT,
  last_check_at    TEXT,
  last_check_exit  INTEGER,
  wait_cwd         TEXT,                  -- where the check runs: the claim's worktree
  -- system
  created_by       TEXT NOT NULL REFERENCES actor(id),
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL,
  closed_at        TEXT,
  wake_count       INTEGER NOT NULL DEFAULT 0 CHECK (wake_count >= 0),
  CHECK ((state = 'closed') = (close_reason IS NOT NULL)),
  CHECK ((state = 'closed') = (closed_at IS NOT NULL)),
  CHECK (state = 'waiting' OR (waiting_check IS NULL AND waiting_reason IS NULL AND next_check_at IS NULL))
);
CREATE INDEX issue_state         ON issue(state);
CREATE INDEX issue_updated       ON issue(updated_at);
CREATE INDEX issue_due           ON issue(next_check_at) WHERE state = 'waiting';

-- src blocks dst: dst is not ready until src is closed.
CREATE TABLE dep (
  src         TEXT NOT NULL REFERENCES issue(id),
  dst         TEXT NOT NULL REFERENCES issue(id),
  created_by  TEXT NOT NULL REFERENCES actor(id),
  created_at  TEXT NOT NULL,
  PRIMARY KEY (src, dst),
  CHECK (src <> dst)
);
CREATE INDEX dep_by_dst ON dep(dst);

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
  CHECK ((released_at IS NULL) = (release_reason IS NULL))
);
CREATE UNIQUE INDEX claim_one_active ON claim(issue_id) WHERE released_at IS NULL;
CREATE INDEX claim_active_lease ON claim(lease_until) WHERE released_at IS NULL;
CREATE INDEX claim_by_actor ON claim(actor, released_at);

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
              'reopen', 'dep_add', 'dep_rm', 'note')),
  payload   TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload))
);
CREATE INDEX event_by_issue ON event(issue_id, seq);

CREATE TRIGGER event_no_update BEFORE UPDATE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER event_no_delete BEFORE DELETE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;

-- Issues are never deleted; they are closed.
CREATE TRIGGER issue_no_delete BEFORE DELETE ON issue
BEGIN SELECT RAISE(ABORT, 'issues are closed, not deleted'); END;

-- Delivery state of `trk note --to-agent` messages. The note itself is an
-- event; this table only records when the MCP server handed it over.
CREATE TABLE inbox (
  note_seq      INTEGER PRIMARY KEY REFERENCES event(seq),
  issue_id      TEXT NOT NULL REFERENCES issue(id),
  delivered_at  TEXT,
  delivered_to  TEXT REFERENCES actor(id)
);
CREATE INDEX inbox_pending ON inbox(issue_id) WHERE delivered_at IS NULL;

-- At most one `trk check` runs at a time, so checks (merges above all) are serial.
CREATE TABLE check_lock (
  id          INTEGER PRIMARY KEY CHECK (id = 1),
  pid         INTEGER NOT NULL,
  host        TEXT,
  started_at  TEXT NOT NULL,
  pgid        INTEGER
);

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
CREATE TRIGGER issue_fts_update AFTER UPDATE OF title, description ON issue BEGIN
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

-- Open and every blocker closed.
CREATE VIEW ready AS
SELECT i.* FROM issue i
WHERE i.state = 'open'
  AND NOT EXISTS (
    SELECT 1 FROM dep d JOIN issue b ON b.id = d.src
    WHERE d.dst = i.id AND b.state <> 'closed'
  );

-- Migration 2: resume_chat.sql
-- Rebuild without renaming the old table: inbox references must keep naming event.
DROP VIEW note;
CREATE TABLE event_chat (
  seq       INTEGER PRIMARY KEY,
  issue_id  TEXT REFERENCES issue(id),
  actor     TEXT NOT NULL REFERENCES actor(id),
  at        TEXT NOT NULL,
  op        TEXT NOT NULL CHECK (op IN (
              'create', 'set', 'claim', 'release', 'wait', 'check', 'close',
              'reopen', 'dep_add', 'dep_rm', 'note', 'resume_chat')),
  payload   TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload))
);
INSERT INTO event_chat SELECT seq, issue_id, actor, at, op, payload FROM event;
DROP TABLE event;
ALTER TABLE event_chat RENAME TO event;
CREATE INDEX event_by_issue ON event(issue_id, seq);
CREATE TRIGGER event_no_update BEFORE UPDATE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER event_no_delete BEFORE DELETE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER note_fts_insert AFTER INSERT ON event WHEN NEW.op = 'note' BEGIN
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.issue_id, 'note', json_extract(NEW.payload, '$.body'));
END;
CREATE VIEW note AS
SELECT seq, issue_id, actor, at,
       json_extract(payload, '$.body') AS body,
       json_extract(payload, '$.amends') AS amends
FROM event WHERE op = 'note';

-- Migration 3: epics.sql
CREATE TABLE epic (
  name         TEXT PRIMARY KEY
               CHECK (name GLOB '[a-z]*' AND name NOT GLOB '*[^a-z0-9-]*'),
  description  TEXT NOT NULL DEFAULT '',
  created_by   TEXT NOT NULL REFERENCES actor(id),
  created_at   TEXT NOT NULL,
  archived_at  TEXT
);
ALTER TABLE issue ADD COLUMN epic TEXT REFERENCES epic(name) ON UPDATE CASCADE;
CREATE INDEX issue_epic ON issue(epic);

-- Rebuild without renaming the old table: inbox references must keep naming event.
DROP VIEW note;
CREATE TABLE event_epic (
  seq       INTEGER PRIMARY KEY,
  issue_id  TEXT REFERENCES issue(id),
  actor     TEXT NOT NULL REFERENCES actor(id),
  at        TEXT NOT NULL,
  op        TEXT NOT NULL CHECK (op IN (
              'create', 'set', 'claim', 'release', 'wait', 'check', 'close',
              'reopen', 'dep_add', 'dep_rm', 'note', 'resume_chat',
              'epic_create', 'epic_rename', 'epic_archive')),
  payload   TEXT NOT NULL DEFAULT '{}' CHECK (json_valid(payload))
);
INSERT INTO event_epic SELECT seq, issue_id, actor, at, op, payload FROM event;
DROP TABLE event;
ALTER TABLE event_epic RENAME TO event;
CREATE INDEX event_by_issue ON event(issue_id, seq);
CREATE TRIGGER event_no_update BEFORE UPDATE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER event_no_delete BEFORE DELETE ON event
BEGIN SELECT RAISE(ABORT, 'event log is append-only'); END;
CREATE TRIGGER note_fts_insert AFTER INSERT ON event WHEN NEW.op = 'note' BEGIN
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.issue_id, 'note', json_extract(NEW.payload, '$.body'));
END;
CREATE VIEW note AS
SELECT seq, issue_id, actor, at,
       json_extract(payload, '$.body') AS body,
       json_extract(payload, '$.amends') AS amends
FROM event WHERE op = 'note';

-- Migration 4: gc.sql
-- Existing closed issues remain pending until their resources are inspected.
ALTER TABLE issue ADD COLUMN gc_collected_at TEXT;
CREATE INDEX issue_gc_pending ON issue(closed_at, id)
  WHERE state = 'closed' AND gc_collected_at IS NULL;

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

-- Migration 5: gc_sessions.sql
-- Earlier GC completion did not account for per-session files.
UPDATE issue SET gc_collected_at = NULL
WHERE gc_collected_at IS NOT NULL
  AND EXISTS (SELECT 1 FROM claim
              WHERE claim.issue_id = issue.id AND claim.actor LIKE 'agent:%');

-- Migration 6: drop_inbox.sql
DROP TABLE inbox;

-- Migration 7: inline SQL in store.rs
ALTER TABLE issue ADD COLUMN waiting_on_pass TEXT NOT NULL DEFAULT 'close' CHECK (waiting_on_pass IN ('close', 'wake'));

-- Migration 8: check_watch.sql
-- Watchers remain visible between queue passes and do not own the queue lock.
CREATE TABLE check_watch (
  pid           INTEGER NOT NULL,
  host          TEXT NOT NULL DEFAULT '',
  started_at    TEXT NOT NULL,
  heartbeat_at  TEXT NOT NULL,
  PRIMARY KEY (pid, host)
);

-- Migration 9: check_runs.sql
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
  output_truncated INTEGER NOT NULL
);

-- Migration 10: inline SQL in store.rs
ALTER TABLE check_run ADD COLUMN wake TEXT CHECK (wake IS NULL OR json_valid(wake));

-- Migration 11: check_schedule.sql
-- Publish watcher cadence and the execution currently holding the queue.
ALTER TABLE check_watch ADD COLUMN pause_seconds INTEGER;
ALTER TABLE check_watch ADD COLUMN last_pass_started_at TEXT;
ALTER TABLE check_watch ADD COLUMN last_pass_finished_at TEXT;
ALTER TABLE check_watch ADD COLUMN next_pass_at TEXT;
ALTER TABLE check_watch ADD COLUMN current_issue_id TEXT;
ALTER TABLE check_watch ADD COLUMN current_started_at TEXT;
ALTER TABLE check_lock ADD COLUMN current_issue_id TEXT;
ALTER TABLE check_lock ADD COLUMN current_started_at TEXT;
ALTER TABLE check_lock ADD COLUMN timeout_seconds INTEGER;

-- Migration 12: queue_settings.sql
-- Desired queue enablement is independent of manually started watchers.
CREATE TABLE queue_setting (
  id       INTEGER PRIMARY KEY CHECK (id = 1),
  enabled  INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
  set_by   TEXT REFERENCES actor(id),
  set_at   TEXT,
  CHECK ((set_by IS NULL) = (set_at IS NULL))
);
INSERT INTO queue_setting (id) VALUES (1);

-- Migration 13: queue_supervisor.sql
-- Observed supervisor identity and the most recent runner failure are independent
-- of desired enablement; stopping the queue must not erase its diagnostics.
CREATE TABLE queue_supervisor (
  id           INTEGER PRIMARY KEY CHECK (id = 1),
  supervisor   TEXT CHECK (supervisor IS NULL OR json_valid(supervisor)),
  last_failure TEXT CHECK (last_failure IS NULL OR json_valid(last_failure))
);
INSERT INTO queue_supervisor (id) VALUES (1);

-- Migration 14: blocker_mode.sql
ALTER TABLE issue ADD COLUMN blocker_mode TEXT NOT NULL DEFAULT 'all'
  CHECK (blocker_mode IN ('all', 'any'));

DROP VIEW ready;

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

-- Migration 15: worker.sql
-- Worker slots follow the session through waits and same-actor restorations.
CREATE TABLE worker_attempt (
  id         TEXT PRIMARY KEY,
  worker     TEXT NOT NULL,
  issue      TEXT NOT NULL REFERENCES issue(id),
  actor      TEXT NOT NULL REFERENCES actor(id),
  claim      INTEGER NOT NULL REFERENCES claim(id),
  phase      TEXT NOT NULL CHECK (phase IN ('reserved', 'launching', 'started', 'ended')),
  pid        INTEGER NOT NULL CHECK (pid > 0),
  host       TEXT,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX worker_attempt_outstanding_issue
  ON worker_attempt(issue) WHERE phase <> 'ended';
CREATE INDEX worker_attempt_outstanding_worker
  ON worker_attempt(worker) WHERE phase <> 'ended';
CREATE INDEX worker_attempt_by_claim ON worker_attempt(claim);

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
BEGIN
  UPDATE worker_attempt SET claim = NEW.id
  WHERE issue = NEW.issue_id AND actor = NEW.actor AND phase <> 'ended';
END;

-- Migration 16: inline SQL in store.rs
ALTER TABLE issue ADD COLUMN difficulty TEXT CHECK (difficulty IN ('small', 'standard', 'hard'));

-- Migration 17: issue_content.sql
-- NULL retains legacy descriptions verbatim; only explicitly filed/converted
-- named content gets a snapshot. No historical issue rows are rewritten.
ALTER TABLE issue ADD COLUMN content TEXT
  CHECK (content IS NULL OR (json_valid(content) AND json_extract(content, '$.kind') IS 'fields'));

-- Migration 18: worker_settings.sql
-- Worker opt-in is independent of queue enablement and survives configuration removal.
CREATE TABLE worker_setting (
  name         TEXT PRIMARY KEY,
  enabled      INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
  set_by       TEXT REFERENCES actor(id),
  set_at       TEXT,
  last_failure TEXT CHECK (last_failure IS NULL OR json_valid(last_failure)),
  CHECK ((set_by IS NULL) = (set_at IS NULL))
);

ALTER TABLE queue_supervisor ADD COLUMN watch_pause TEXT NOT NULL DEFAULT '30s';
ALTER TABLE queue_supervisor ADD COLUMN watch_no_gc INTEGER NOT NULL DEFAULT 0 CHECK (watch_no_gc IN (0, 1));

-- Migration 19: inline SQL in store.rs
ALTER TABLE worker_setting ADD COLUMN last_dispatch TEXT CHECK (last_dispatch IS NULL OR json_valid(last_dispatch));

-- Migration 20: runs.sql
-- A run outlives each claim and never depends on a terminal address.
CREATE TABLE run (
  id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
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
  CHECK ((phase = 'ended') = (ended_at IS NOT NULL)),
  CHECK ((ended_at IS NULL) = (outcome IS NULL))
);
CREATE INDEX run_issue ON run(issue_id, created_at);
CREATE INDEX run_actor_live ON run(actor) WHERE ended_at IS NULL;
ALTER TABLE claim ADD COLUMN run_id TEXT REFERENCES run(id);
ALTER TABLE claim ADD COLUMN authority_generation INTEGER;
CREATE INDEX claim_run ON claim(run_id, authority_generation);
ALTER TABLE worker_attempt ADD COLUMN run_id TEXT REFERENCES run(id);
CREATE INDEX worker_attempt_run ON worker_attempt(run_id);

-- Only explicit restoration events prove continuity. Actor/terminal reuse alone
-- does not, and ordinary manually acquired claims remain unbound.
CREATE TEMP TABLE run_legacy_edge AS
SELECT c.id AS child, min(p.id) AS parent
FROM claim c JOIN event e ON e.issue_id = c.issue_id AND e.op = 'claim'
  AND json_extract(e.payload, '$.claim') = c.id
JOIN claim p ON p.id = json_extract(e.payload, '$.resumed_from')
  AND p.id < c.id AND p.issue_id = c.issue_id AND p.actor = c.actor
  AND p.release_reason = 'waiting' AND p.released_at <= c.claimed_at
  AND p.id = (SELECT max(prior.id) FROM claim prior WHERE prior.issue_id = c.issue_id AND prior.id < c.id)
GROUP BY c.id
HAVING count(DISTINCT p.id) = 1;
CREATE INDEX run_legacy_edge_parent ON run_legacy_edge(parent);
CREATE TEMP TABLE run_legacy_lineage AS
WITH RECURSIVE lineage(claim, root, generation) AS (
  SELECT c.id, c.id, 1 FROM claim c
  WHERE NOT EXISTS (SELECT 1 FROM run_legacy_edge e WHERE e.child = c.id)
  UNION ALL
  SELECT e.child, l.root, l.generation + 1
  FROM lineage l JOIN run_legacy_edge e ON e.parent = l.claim
)
SELECT * FROM lineage;
CREATE UNIQUE INDEX run_legacy_lineage_claim ON run_legacy_lineage(claim);
CREATE INDEX run_legacy_lineage_root ON run_legacy_lineage(root);
CREATE TEMP TABLE run_legacy_root AS
SELECT l.root,
  lower(hex(randomblob(4)) || '-' || hex(randomblob(2)) || '-4' ||
    substr(hex(randomblob(2)), 2) || '-' ||
    substr('89ab', abs(random() % 4) + 1, 1) || substr(hex(randomblob(2)), 2) || '-' ||
    hex(randomblob(6))) AS id,
  max(l.claim) AS current_claim
FROM run_legacy_lineage l JOIN claim c ON c.id = l.claim
GROUP BY l.root
HAVING max(nullif(trim(c.agent), '') IS NOT NULL OR nullif(trim(c.launcher), '') IS NOT NULL
  OR nullif(trim(c.terminal), '') IS NOT NULL
  OR EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = c.id)) = 1;
CREATE UNIQUE INDEX run_legacy_root_id ON run_legacy_root(root);
-- Bound terminal evidence to this execution, not a later replacement. Event
-- sequence resolves same-clock-tick transitions when the next claim is recorded.
CREATE TEMP TABLE run_legacy_end AS
SELECT r.root, min(e.seq) AS seq
FROM run_legacy_root r JOIN claim last ON last.id = r.current_claim
JOIN event e ON e.issue_id = last.issue_id AND e.op IN ('close', 'reopen')
LEFT JOIN claim next ON next.id = (
  SELECT min(n.id) FROM claim n WHERE n.issue_id = last.issue_id AND n.id > last.id)
WHERE e.at >= CASE WHEN last.release_reason = 'waiting' THEN last.released_at ELSE last.claimed_at END
  AND (last.release_reason = 'waiting' OR e.at <= last.released_at)
  AND e.seq > coalesce((SELECT min(ce.seq) FROM event ce
    WHERE ce.issue_id = last.issue_id AND ce.op = 'claim'
      AND json_extract(ce.payload, '$.claim') = last.id), 0)
  AND (next.id IS NULL OR
    CASE WHEN EXISTS (SELECT 1 FROM event ne WHERE ne.issue_id = next.issue_id
      AND ne.op = 'claim' AND json_extract(ne.payload, '$.claim') = next.id)
    THEN e.seq < (SELECT min(ne.seq) FROM event ne WHERE ne.issue_id = next.issue_id
      AND ne.op = 'claim' AND json_extract(ne.payload, '$.claim') = next.id)
    ELSE e.at < next.claimed_at END)
GROUP BY r.root;
CREATE UNIQUE INDEX run_legacy_end_root ON run_legacy_end(root);
INSERT INTO run (id, issue_id, actor, harness, worktree, worker,
  authority_generation, current_claim, phase, created_at, ended_at, outcome, host, launcher, terminal)
SELECT r.id, first.issue_id, first.actor, a.harness, first.worktree,
  (SELECT w.worker FROM worker_attempt w JOIN run_legacy_lineage wl ON wl.claim = w.claim
   WHERE wl.root = r.root ORDER BY w.claim LIMIT 1),
  l.generation, last.id,
  CASE
    WHEN EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended') THEN 'ended'
    WHEN last.released_at IS NULL THEN coalesce(
      (SELECT nullif(w.phase, 'ended') FROM worker_attempt w WHERE w.claim = last.id LIMIT 1), 'started')
    WHEN last.release_reason = 'waiting' AND i.state = 'waiting'
      AND last.id = (SELECT max(c.id) FROM claim c WHERE c.issue_id = i.id)
      AND NOT EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended') THEN 'waiting'
    ELSE 'ended' END,
  first.claimed_at,
  CASE WHEN (last.released_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended'))
    OR (last.release_reason = 'waiting' AND i.state = 'waiting'
      AND last.id = (SELECT max(c.id) FROM claim c WHERE c.issue_id = i.id)
      AND NOT EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended'))
    THEN NULL
    WHEN last.release_reason = 'waiting' THEN coalesce(ending.at, last.released_at, i.updated_at)
    ELSE coalesce(last.released_at, i.updated_at) END,
  CASE WHEN (last.released_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended'))
    OR (last.release_reason = 'waiting' AND i.state = 'waiting'
      AND last.id = (SELECT max(c.id) FROM claim c WHERE c.issue_id = i.id)
      AND NOT EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended'))
    THEN NULL
    WHEN last.released_at IS NULL THEN 'session_ended'
    WHEN last.release_reason = 'waiting' THEN
      CASE WHEN ending.op = 'close' THEN coalesce(json_extract(ending.payload, '$.reason'), 'closed')
        WHEN ending.op = 'reopen' THEN 'reopened'
        WHEN i.state = 'waiting' AND last.id = (SELECT max(c.id) FROM claim c WHERE c.issue_id = i.id)
          AND EXISTS (SELECT 1 FROM worker_attempt w WHERE w.claim = last.id AND w.phase = 'ended')
          THEN 'session_ended'
        ELSE 'legacy_unknown' END
    WHEN last.release_reason = 'closed' THEN coalesce(json_extract(ending.payload, '$.reason'), 'closed')
    WHEN last.release_reason = 'unclaimed' THEN 'released'
    ELSE last.release_reason END,
  first.host, first.launcher, last.terminal
FROM run_legacy_root r JOIN claim first ON first.id = r.root
JOIN claim last ON last.id = r.current_claim JOIN actor a ON a.id = first.actor
JOIN issue i ON i.id = first.issue_id
JOIN run_legacy_lineage l ON l.claim = last.id
LEFT JOIN run_legacy_end ending_ref ON ending_ref.root = r.root
LEFT JOIN event ending ON ending.seq = ending_ref.seq;
UPDATE claim SET
  run_id = (SELECT r.id FROM run_legacy_lineage l JOIN run_legacy_root r ON r.root = l.root WHERE l.claim = claim.id),
  authority_generation = (SELECT l.generation FROM run_legacy_lineage l JOIN run_legacy_root r ON r.root = l.root WHERE l.claim = claim.id);
UPDATE worker_attempt SET run_id = (SELECT c.run_id FROM claim c WHERE c.id = worker_attempt.claim);
DROP TABLE run_legacy_end;
DROP TABLE run_legacy_root;
DROP TABLE run_legacy_lineage;
DROP TABLE run_legacy_edge;

-- Restoration follows the durable identity, never just an actor string.
DROP TRIGGER worker_attempt_claim_restore;
CREATE TRIGGER worker_attempt_claim_restore AFTER INSERT ON claim
WHEN NEW.run_id IS NOT NULL
BEGIN
  UPDATE worker_attempt SET claim = NEW.id, phase = 'started'
  WHERE run_id = NEW.run_id AND phase <> 'ended';
END;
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

-- Migration 21: rex.sql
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

-- Migration 22: omp.sql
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

-- Migration 23: run_session.sql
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

-- Migration 24: inbox.sql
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

-- Migration 25: waits.sql
-- Acceptance snapshots and observations outlive short-lived execution telemetry.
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
CREATE TABLE legacy_wait_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES accepted_wait(wait_id),
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot))
);

-- Presence of an old shell command, NOT its contents, selects compatibility mode.
-- Migration captures evidence only; it never runs a command or fabricates a result.
INSERT INTO accepted_wait(wait_id, issue_id, revision, original_claim, snapshot)
SELECT 'legacy-wait-' || i.id || '-' || coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'), 0),
       i.id,
       coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op IN ('wait','claim','release','close','reopen','set')), 0),
       (SELECT max(id) FROM claim WHERE issue_id = i.id),
       json_patch(json_object(
         'wait_id', 'legacy-wait-' || i.id || '-' || coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'), 0),
         'revision', coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op IN ('wait','claim','release','close','reopen','set')), 0),
         'accepted_at', coalesce((SELECT at FROM event WHERE issue_id = i.id AND op = 'wait' ORDER BY seq DESC LIMIT 1), i.updated_at),
         'pending_work', coalesce(i.waiting_reason, ''),
         'obligations', json_object('issue_type', i.type),
         'legacy_record', json_object('issue_id', i.id, 'wait_event', (SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'))
       ), CASE WHEN i.waiting_check IS NULL THEN json_object('kind', 'manual') ELSE
         json_object('kind', 'legacy_shell', 'condition', i.waiting_check,
           'interval', coalesce(i.check_interval, 300), 'on_pass', i.waiting_on_pass, 'cwd', i.wait_cwd)
       END)
FROM issue i WHERE i.state = 'waiting';

PRAGMA user_version = 25;
