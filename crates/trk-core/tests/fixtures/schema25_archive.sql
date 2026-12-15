-- Historical offline migration (scripts/migrate_schema25.py), before sealing.
CREATE TABLE schema25_accepted_wait (
  wait_id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  revision INTEGER NOT NULL,
  original_claim INTEGER REFERENCES claim(id),
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot)),
  UNIQUE(issue_id, revision)
);
CREATE TABLE schema25_legacy_wait_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES schema25_accepted_wait(wait_id),
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot))
);
CREATE TABLE schema25_gate_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES schema25_accepted_wait(wait_id),
  attempt_id TEXT NOT NULL UNIQUE,
  finished_at TEXT NOT NULL,
  snapshot TEXT NOT NULL CHECK(json_valid(snapshot))
);
CREATE TABLE schema25_issue_wait (
  id TEXT PRIMARY KEY REFERENCES issue(id),
  waiting_check TEXT,
  last_check_exit INTEGER
);
CREATE TABLE schema25_object (
  type TEXT NOT NULL, name TEXT PRIMARY KEY, tbl_name TEXT NOT NULL, sql TEXT
);
