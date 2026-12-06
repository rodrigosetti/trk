-- Harness identity belongs to a durable run, never to an independent actor registry.
CREATE TABLE omp_run (
  run_id TEXT PRIMARY KEY REFERENCES run(id),
  project TEXT NOT NULL,
  conversation TEXT NOT NULL,
  cwd TEXT NOT NULL,
  file TEXT,
  instance TEXT,
  socket TEXT,
  server_instance TEXT,
  CHECK ((file IS NULL AND instance IS NULL AND socket IS NULL AND server_instance IS NULL)
      OR (file IS NOT NULL AND instance IS NOT NULL AND socket IS NOT NULL AND server_instance IS NOT NULL))
);

-- Superseded harness processes cannot regain authority by replaying a callback.
CREATE TABLE omp_instance (
  run_id TEXT NOT NULL REFERENCES omp_run(run_id),
  instance TEXT NOT NULL,
  PRIMARY KEY (run_id, instance)
);
