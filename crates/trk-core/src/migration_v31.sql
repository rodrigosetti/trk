-- No foreign key to check_lock: losing the coordinator cannot free an effect.
-- The entire resource set belongs to one row. There are no partial allocations.
CREATE TABLE queue_execution (
  generation INTEGER PRIMARY KEY AUTOINCREMENT,
  execution_id TEXT NOT NULL UNIQUE,
  issue_id TEXT NOT NULL UNIQUE REFERENCES issue(id),
  owner TEXT NOT NULL CHECK (json_valid(owner)),
  phase TEXT NOT NULL CHECK (phase IN ('reserved','running','reconcile','observed','delivering','replacing','cleanup','finished')),
  attempt_id TEXT,
  claim_id INTEGER REFERENCES claim(id),
  pgid INTEGER,
  child_birth TEXT,
  CHECK ((pgid IS NULL) = (child_birth IS NULL))
);
