-- RE-SYNC-2. Additive tables for an acknowledged recallengine-sync/v1 batch.
-- Inspect does not write these tables. A rolled-back apply does not keep them.

CREATE TABLE IF NOT EXISTS corpus_binding (
  corpus_id            TEXT PRIMARY KEY,
  account_fingerprint  TEXT,
  generation           INTEGER NOT NULL,
  bound_at             TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS source_batches (
  batch_id             TEXT PRIMARY KEY,
  corpus_id            TEXT NOT NULL,
  account_fingerprint  TEXT NOT NULL,
  sha256               TEXT NOT NULL,
  byte_length          INTEGER NOT NULL,
  schema               TEXT NOT NULL,
  source               TEXT NOT NULL,
  captured_at          TEXT NOT NULL,
  scope                TEXT NOT NULL,
  coverage             TEXT NOT NULL,
  status               TEXT NOT NULL CHECK (status IN ('applied', 'noop')),
  received_at          TEXT NOT NULL,
  applied_revision     INTEGER
);

CREATE TABLE IF NOT EXISTS observations (
  id           INTEGER PRIMARY KEY,
  batch_id     TEXT NOT NULL,
  corpus_id    TEXT NOT NULL,
  entity_kind  TEXT NOT NULL,
  entity_id    TEXT NOT NULL,
  digest       TEXT,
  observed_at  TEXT NOT NULL,
  note         TEXT
);

CREATE TABLE IF NOT EXISTS content_variants (
  id          INTEGER PRIMARY KEY,
  message_id  TEXT NOT NULL,
  digest      TEXT NOT NULL,
  batch_id    TEXT,
  source      TEXT NOT NULL,
  status      TEXT NOT NULL CHECK (status IN ('conflict', 'provisional', 'confirmed')),
  raw_json    TEXT NOT NULL,
  created_at  TEXT NOT NULL,
  UNIQUE (message_id, digest)
);

CREATE TABLE IF NOT EXISTS project_memberships (
  id                        INTEGER PRIMARY KEY,
  corpus_id                 TEXT NOT NULL,
  provider_conversation_id  TEXT NOT NULL,
  provider_project_id       TEXT,
  state                     TEXT NOT NULL CHECK (state IN ('known', 'unknown')),
  batch_id                  TEXT NOT NULL,
  observed_at               TEXT NOT NULL,
  valid_to                  TEXT
);
CREATE INDEX IF NOT EXISTS idx_project_memberships_current
  ON project_memberships (corpus_id, provider_conversation_id, valid_to);

CREATE TABLE IF NOT EXISTS change_log (
  id           INTEGER PRIMARY KEY,
  revision     INTEGER,
  batch_id     TEXT,
  entity_kind  TEXT NOT NULL,
  entity_id    TEXT NOT NULL,
  change_kind  TEXT NOT NULL,
  created_at   TEXT NOT NULL
);
