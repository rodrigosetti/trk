-- Worker-owned destinations are independent of supervisor process environment.
CREATE TABLE worker_rex_destination (
  worker      TEXT PRIMARY KEY,
  target      TEXT NOT NULL CHECK (json_valid(target)),
  set_by      TEXT NOT NULL REFERENCES actor(id),
  set_at      TEXT NOT NULL
);
