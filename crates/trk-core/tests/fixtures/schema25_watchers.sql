-- Additional paired evidence in the self-hosted offline migration.
CREATE TABLE schema25_check_watch(
  pid INT,
  host TEXT,
  started_at TEXT,
  heartbeat_at TEXT,
  pause_seconds INT,
  last_pass_started_at TEXT,
  last_pass_finished_at TEXT,
  next_pass_at TEXT,
  current_issue_id TEXT,
  current_started_at TEXT
);
CREATE TABLE schema25_watcher_probe (
                    pid INTEGER NOT NULL, host TEXT NOT NULL, local_host TEXT NOT NULL,
                    checked_at TEXT NOT NULL, probe TEXT NOT NULL, PRIMARY KEY(pid,host));
