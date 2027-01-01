-- A preparation is not a binding. Its unique path survives process death;
-- retries inspect that exact checkout before attempting publication again.
CREATE TABLE adoption_intent (
  issue_id TEXT NOT NULL REFERENCES issue(id),
  repository_id TEXT NOT NULL REFERENCES repository(id),
  branch TEXT NOT NULL,
  worktree TEXT NOT NULL UNIQUE,
  actor TEXT NOT NULL REFERENCES actor(id),
  at TEXT NOT NULL,
  PRIMARY KEY(repository_id, branch)
);

CREATE TABLE work_binding (
  issue_id TEXT NOT NULL REFERENCES issue(id),
  revision INTEGER NOT NULL CHECK (revision > 0),
  record TEXT NOT NULL CHECK (json_valid(record) AND json_extract(record,'$.revision') IS revision),
  PRIMARY KEY(issue_id, revision)
);
CREATE INDEX work_binding_branch ON work_binding(json_extract(record,'$.repository_id'), json_extract(record,'$.branch'));
CREATE INDEX work_binding_path ON work_binding(json_extract(record,'$.worktree'));
CREATE TRIGGER work_binding_no_update BEFORE UPDATE ON work_binding
BEGIN SELECT RAISE(ABORT, 'work binding history is immutable'); END;
CREATE TRIGGER work_binding_no_delete BEFORE DELETE ON work_binding
BEGIN SELECT RAISE(ABORT, 'work binding history is immutable'); END;
