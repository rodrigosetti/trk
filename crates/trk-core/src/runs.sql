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
