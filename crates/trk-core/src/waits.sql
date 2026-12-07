-- Acceptance snapshots and observations outlive short-lived execution telemetry.
CREATE TABLE accepted_wait (
  wait_id TEXT PRIMARY KEY,
  issue_id TEXT NOT NULL REFERENCES issue(id),
  revision INTEGER NOT NULL,
  original_claim INTEGER REFERENCES claim(id),
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot)),
  UNIQUE(issue_id, revision)
);
CREATE INDEX accepted_wait_issue ON accepted_wait(issue_id, revision DESC);
CREATE TABLE gate_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES accepted_wait(wait_id),
  attempt_id TEXT NOT NULL UNIQUE,
  finished_at TEXT NOT NULL,
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot))
);
CREATE INDEX gate_result_wait ON gate_result(wait_id, finished_at DESC);
CREATE TABLE wait_delivery (
  event_id INTEGER PRIMARY KEY REFERENCES event(seq),
  claim_id INTEGER NOT NULL REFERENCES claim(id),
  cause TEXT NOT NULL CHECK (json_valid(cause)),
  status TEXT NOT NULL,
  detail TEXT NOT NULL
);
CREATE TABLE legacy_wait_result (
  result_id TEXT PRIMARY KEY,
  wait_id TEXT NOT NULL REFERENCES accepted_wait(wait_id),
  snapshot TEXT NOT NULL CHECK (json_valid(snapshot))
);

-- Presence of an old shell command, NOT its contents, selects compatibility mode.
-- Migration captures evidence only; it never runs a command or fabricates a result.
INSERT INTO accepted_wait(wait_id, issue_id, revision, original_claim, snapshot)
SELECT 'legacy-wait-' || i.id || '-' || coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'), 0),
       i.id,
       coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op IN ('wait','claim','release','close','reopen','set')), 0),
       (SELECT max(id) FROM claim WHERE issue_id = i.id),
       json_patch(json_object(
         'wait_id', 'legacy-wait-' || i.id || '-' || coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'), 0),
         'revision', coalesce((SELECT max(seq) FROM event WHERE issue_id = i.id AND op IN ('wait','claim','release','close','reopen','set')), 0),
         'accepted_at', coalesce((SELECT at FROM event WHERE issue_id = i.id AND op = 'wait' ORDER BY seq DESC LIMIT 1), i.updated_at),
         'pending_work', coalesce(i.waiting_reason, ''),
         'obligations', json_object('issue_type', i.type),
         'legacy_record', json_object('issue_id', i.id, 'wait_event', (SELECT max(seq) FROM event WHERE issue_id = i.id AND op = 'wait'))
       ), CASE WHEN i.waiting_check IS NULL THEN json_object('kind', 'manual') ELSE
         json_object('kind', 'legacy_shell', 'condition', i.waiting_check,
           'interval', coalesce(i.check_interval, 300), 'on_pass', i.waiting_on_pass, 'cwd', i.wait_cwd)
       END)
FROM issue i WHERE i.state = 'waiting';
