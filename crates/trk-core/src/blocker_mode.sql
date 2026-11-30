ALTER TABLE issue ADD COLUMN blocker_mode TEXT NOT NULL DEFAULT 'all'
  CHECK (blocker_mode IN ('all', 'any'));

DROP VIEW ready;

-- Open and its incoming blocker mode is satisfied by completed blockers.
CREATE VIEW ready AS
SELECT i.* FROM issue i
WHERE i.state = 'open'
  AND (
    NOT EXISTS (
      SELECT 1 FROM dep d JOIN issue b ON b.id = d.src
      WHERE d.dst = i.id AND (b.state <> 'closed' OR b.close_reason IS NOT 'done')
    )
    OR (i.blocker_mode = 'any' AND EXISTS (
      SELECT 1 FROM dep d JOIN issue b ON b.id = d.src
      WHERE d.dst = i.id AND b.state = 'closed' AND b.close_reason = 'done'
    ))
  );
