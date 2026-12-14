-- Version 27: manual waits and named gates only. Admission runs under the
-- migration transaction before this SQL; incompatible evidence is never erased.
-- Keep references in other tables/views/triggers pointed at the replacement.
PRAGMA legacy_alter_table = ON;
ALTER TABLE issue RENAME TO issue_v26;
CREATE TABLE issue (
  id               TEXT PRIMARY KEY,      -- Opaque key; existing values are copied verbatim.
  state            TEXT NOT NULL DEFAULT 'open'
                   CHECK (state IN ('open', 'claimed', 'waiting', 'closed')),
  title            TEXT NOT NULL CHECK (length(title) > 0),
  description      TEXT NOT NULL DEFAULT '',
  content          TEXT CHECK (content IS NULL OR (json_valid(content) AND json_extract(content, '$.kind') IS 'fields')),
  priority         TEXT NOT NULL DEFAULT 'P2' CHECK (priority IN ('P0', 'P1', 'P2', 'P3')),
  difficulty       TEXT CHECK (difficulty IN ('small', 'standard', 'hard')),
  -- Legacy SQL fallback is inert: Ctx::create always supplies the configured type.
  type             TEXT NOT NULL DEFAULT 'code-change'   -- routes the issue to an agent
                   CHECK (length(trim(type)) > 0),
  tags             TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(tags) AND json_type(tags) = 'array'),
  close_reason     TEXT CHECK (close_reason IN ('done', 'abandoned')),
  blocker_mode     TEXT NOT NULL DEFAULT 'all' CHECK (blocker_mode IN ('all', 'any')),
  -- waiting
  waiting_reason   TEXT,
  waiting_on_pass  TEXT NOT NULL DEFAULT 'close' CHECK (waiting_on_pass IN ('close', 'wake')),
  check_interval   INTEGER,               -- seconds between checks
  next_check_at    TEXT,
  last_check_at    TEXT,
  wait_cwd         TEXT,                  -- where the check runs: the claim's worktree
  -- system
  created_by       TEXT NOT NULL REFERENCES actor(id),
  created_at       TEXT NOT NULL,
  updated_at       TEXT NOT NULL,
  closed_at        TEXT,
  wake_count       INTEGER NOT NULL DEFAULT 0 CHECK (wake_count >= 0),
  epic             TEXT REFERENCES epic(name) ON UPDATE CASCADE,
  gc_collected_at  TEXT,
  CHECK ((state = 'closed') = (close_reason IS NOT NULL)),
  CHECK ((state = 'closed') = (closed_at IS NOT NULL)),
  CHECK (state = 'waiting' OR (waiting_reason IS NULL AND next_check_at IS NULL))
);
INSERT INTO issue (id, state, title, description, content, priority, difficulty, type, tags, close_reason, blocker_mode, waiting_reason, waiting_on_pass, check_interval, next_check_at, last_check_at, wait_cwd, created_by, created_at, updated_at, closed_at, wake_count, epic, gc_collected_at)
SELECT id, state, title, description, content, priority, difficulty, type, tags, close_reason, blocker_mode, waiting_reason, waiting_on_pass, check_interval, next_check_at, last_check_at, wait_cwd, created_by, created_at, updated_at, closed_at, wake_count, epic, gc_collected_at FROM issue_v26;
DROP TABLE issue_v26;
CREATE INDEX issue_state         ON issue(state);
CREATE INDEX issue_updated       ON issue(updated_at);
CREATE INDEX issue_due           ON issue(next_check_at) WHERE state = 'waiting';
CREATE INDEX issue_epic          ON issue(epic);
CREATE INDEX issue_gc_pending ON issue(closed_at, id)
  WHERE state = 'closed' AND gc_collected_at IS NULL;
CREATE TRIGGER issue_no_delete BEFORE DELETE ON issue
BEGIN SELECT RAISE(ABORT, 'issues are closed, not deleted'); END;
CREATE TRIGGER issue_gc_reserved BEFORE UPDATE OF state ON issue
WHEN OLD.state = 'closed' AND NEW.state <> 'closed'
  AND EXISTS (SELECT 1 FROM gc_reservation WHERE issue_id = OLD.id)
BEGIN SELECT RAISE(ABORT, 'issue garbage collection is running; retry after it finishes'); END;
CREATE TRIGGER issue_gc_reopen AFTER UPDATE OF state ON issue
WHEN OLD.state = 'closed' AND NEW.state <> 'closed'
BEGIN UPDATE issue SET gc_collected_at = NULL WHERE id = NEW.id; END;
CREATE TRIGGER issue_fts_insert AFTER INSERT ON issue BEGIN
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.id, 'issue', NEW.title || ' ' || NEW.description);
END;
CREATE TRIGGER issue_fts_update AFTER UPDATE OF title, description ON issue BEGIN
  DELETE FROM search WHERE issue_id = NEW.id AND source = 'issue';
  INSERT INTO search (issue_id, source, body)
  VALUES (NEW.id, 'issue', NEW.title || ' ' || NEW.description);
END;
CREATE TRIGGER worker_attempt_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state IN ('open', 'closed')
BEGIN
  UPDATE worker_attempt SET phase = 'ended'
  WHERE issue = NEW.id AND phase <> 'ended';
END;
CREATE TRIGGER run_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state = 'closed' OR (OLD.state = 'waiting' AND NEW.state = 'open')
BEGIN
  UPDATE run SET phase = 'ended', ended_at = NEW.updated_at,
    outcome = CASE WHEN NEW.state = 'closed' THEN NEW.close_reason ELSE 'reopened' END
  WHERE issue_id = NEW.id AND ended_at IS NULL;
END;
CREATE TRIGGER run_session_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state = 'closed' OR (OLD.state IN ('waiting', 'closed') AND NEW.state = 'open')
BEGIN
  UPDATE run_session SET revoked = 1
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.id);
END;
DROP TABLE legacy_wait_result;
PRAGMA legacy_alter_table = OFF;
