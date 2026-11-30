-- Desired queue enablement is independent of manually started watchers.
CREATE TABLE queue_setting (
  id       INTEGER PRIMARY KEY CHECK (id = 1),
  enabled  INTEGER NOT NULL DEFAULT 0 CHECK (enabled IN (0, 1)),
  set_by   TEXT REFERENCES actor(id),
  set_at   TEXT,
  CHECK ((set_by IS NULL) = (set_at IS NULL))
);
INSERT INTO queue_setting (id) VALUES (1);
