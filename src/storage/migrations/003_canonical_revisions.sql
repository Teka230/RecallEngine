-- Official content publications. A row exists only after a canonical commit.
-- An import run, a failure, and a sidecar-only pass do not insert a revision.

CREATE TABLE IF NOT EXISTS canonical_revisions (
  revision        INTEGER PRIMARY KEY,
  import_run_id   TEXT NOT NULL REFERENCES import_runs(id),
  published_at    TEXT NOT NULL,
  coverage        TEXT NOT NULL,
  generation      INTEGER NOT NULL,
  minor           INTEGER NOT NULL
);
