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
