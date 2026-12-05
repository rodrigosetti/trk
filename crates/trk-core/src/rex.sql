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
