-- Shared by SQLite and Postgres. {blob} and {id} are filled in per dialect.
CREATE TABLE IF NOT EXISTS meta (
  key   TEXT PRIMARY KEY,
  value BIGINT NOT NULL
);
CREATE TABLE IF NOT EXISTS repo (
  id         {id},
  name       TEXT NOT NULL UNIQUE,
  location   TEXT NOT NULL DEFAULT '',
  extractor  INTEGER NOT NULL DEFAULT 0,
  trunk_name TEXT NOT NULL DEFAULT '',
  trunk_pinned BOOLEAN NOT NULL DEFAULT FALSE,
  trunk      {blob},
  boundary   {blob} NOT NULL DEFAULT '',
  published  BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE TABLE IF NOT EXISTS head (
  repo         BIGINT NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
  name         TEXT NOT NULL,
  oid          {blob} NOT NULL,
  squash_patch {blob},
  PRIMARY KEY (repo, name)
);
CREATE TABLE IF NOT EXISTS commits (
  id          {id},
  repo        BIGINT NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
  oid         {blob} NOT NULL,
  parents     {blob} NOT NULL,
  author      TEXT NOT NULL,
  email       TEXT NOT NULL,
  author_time BIGINT NOT NULL,
  commit_time BIGINT NOT NULL,
  subject     TEXT NOT NULL,
  patch       {blob},
  boundary    BOOLEAN NOT NULL,
  staged      BOOLEAN NOT NULL,
  UNIQUE (repo, oid)
);
CREATE TABLE IF NOT EXISTS symbol (
  id   {id},
  repo BIGINT NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
  path TEXT NOT NULL,
  qual TEXT NOT NULL,
  UNIQUE (repo, path, qual)
);
CREATE TABLE IF NOT EXISTS change (
  commit_id   BIGINT NOT NULL REFERENCES commits(id) ON DELETE CASCADE,
  symbol      BIGINT NOT NULL REFERENCES symbol(id) ON DELETE CASCADE,
  kind        TEXT NOT NULL,
  from_symbol BIGINT,
  old         {blob},
  new         {blob},
  PRIMARY KEY (commit_id, symbol)
);
CREATE INDEX IF NOT EXISTS change_by_symbol ON change (symbol);
CREATE TABLE IF NOT EXISTS file (
  repo     BIGINT NOT NULL REFERENCES repo(id) ON DELETE CASCADE,
  path     TEXT NOT NULL,
  blob     {blob} NOT NULL,
  outline  TEXT,
  manifest TEXT,
  PRIMARY KEY (repo, path)
);
