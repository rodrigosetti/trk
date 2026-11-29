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
