-- Observed supervisor identity and the most recent runner failure are independent
-- of desired enablement; stopping the queue must not erase its diagnostics.
CREATE TABLE queue_supervisor (
  id           INTEGER PRIMARY KEY CHECK (id = 1),
  supervisor   TEXT CHECK (supervisor IS NULL OR json_valid(supervisor)),
  last_failure TEXT CHECK (last_failure IS NULL OR json_valid(last_failure))
);
INSERT INTO queue_supervisor (id) VALUES (1);
