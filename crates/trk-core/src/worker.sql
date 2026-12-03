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
