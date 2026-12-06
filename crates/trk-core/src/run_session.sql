-- Only new launch admissions can bind their original supervisor process.
-- Migration deliberately grants no recovery authority to preexisting runs.
CREATE TABLE run_session (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  pid INTEGER CHECK (pid > 0),
  birth TEXT CHECK (length(birth) > 0),
  host TEXT CHECK (length(host) > 0),
  revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1)),
  CHECK ((pid IS NULL) = (birth IS NULL) AND (pid IS NULL) = (host IS NULL))
);

-- Only expiry of a confirmed started session retains recovery authority.
CREATE TRIGGER run_session_end AFTER UPDATE OF ended_at ON run
WHEN NEW.ended_at IS NOT NULL
  AND (NEW.outcome <> 'expired' OR OLD.phase <> 'started')
BEGIN
  UPDATE run_session SET revoked = 1 WHERE run_id = NEW.id;
END;

-- Another owner supersedes the original session even without a replacement run.
CREATE TRIGGER run_session_replacement AFTER INSERT ON claim
BEGIN
  UPDATE run_session SET revoked = 1
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.issue_id)
    AND run_id IS NOT NEW.run_id;
END;

-- Closing an expired run must revoke it even though its ended_at is unchanged.
CREATE TRIGGER run_session_issue_end AFTER UPDATE OF state ON issue
WHEN NEW.state = 'closed' OR (OLD.state IN ('waiting', 'closed') AND NEW.state = 'open')
BEGIN
  UPDATE run_session SET revoked = 1
  WHERE run_id IN (SELECT id FROM run WHERE issue_id = NEW.id);
END;
