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
