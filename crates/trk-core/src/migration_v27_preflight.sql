SELECT
  EXISTS(SELECT 1 FROM issue WHERE waiting_check IS NOT NULL OR last_check_exit IS NOT NULL)
  OR EXISTS(SELECT 1 FROM legacy_wait_result)
  OR EXISTS(SELECT 1 FROM issue AS i JOIN accepted_wait AS w ON w.issue_id = i.id
    WHERE i.state = 'waiting' AND json_extract(w.snapshot, '$.kind') = 'gated'
      AND w.revision = (SELECT max(revision) FROM accepted_wait WHERE issue_id = i.id))
  OR EXISTS(SELECT 1 FROM accepted_wait
    WHERE coalesce(json_extract(snapshot, '$.kind') NOT IN ('manual', 'gated'), 1)
       OR json_type(snapshot, '$.legacy_record') IS NOT NULL),
  EXISTS(SELECT 1 FROM claim WHERE released_at IS NULL)
  OR EXISTS(SELECT 1 FROM run WHERE ended_at IS NULL)
  OR EXISTS(SELECT 1 FROM run_session WHERE revoked = 0 AND pid IS NOT NULL)
  OR EXISTS(SELECT 1 FROM worker_attempt WHERE phase <> 'ended')
  OR EXISTS(SELECT 1 FROM check_lock)
  OR EXISTS(SELECT 1 FROM check_watch)
  OR EXISTS(SELECT 1 FROM queue_supervisor WHERE supervisor IS NOT NULL)
  OR EXISTS(SELECT 1 FROM queue_setting WHERE enabled = 1)
  OR EXISTS(SELECT 1 FROM worker_setting WHERE enabled = 1);
