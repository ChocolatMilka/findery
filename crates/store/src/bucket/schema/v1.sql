-- Version 1, from an empty database.

CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    spec_json    TEXT NOT NULL,
    host_root    TEXT NOT NULL,
    created_at   INTEGER NOT NULL,
    updated_at   INTEGER NOT NULL,
    last_sync_at INTEGER
);

CREATE TABLE IF NOT EXISTS files (
    project_id   TEXT NOT NULL,
    path         TEXT NOT NULL,
    lang         TEXT NOT NULL,
    origin       TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    size         INTEGER NOT NULL,
    mtime_ns     INTEGER NOT NULL,
    chunk_count  INTEGER NOT NULL,
    indexed_at   INTEGER NOT NULL,
    PRIMARY KEY (project_id, path)
);

CREATE TABLE IF NOT EXISTS chunks (
    id           TEXT PRIMARY KEY,
    project_id   TEXT NOT NULL,
    path         TEXT NOT NULL,
    lang         TEXT NOT NULL,
    ordinal      INTEGER NOT NULL,
    kind         TEXT NOT NULL,
    symbol       TEXT,
    breadcrumb   TEXT,
    start_line   INTEGER NOT NULL,
    end_line     INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    text         TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS chunks_by_file    ON chunks (project_id, path);
CREATE INDEX IF NOT EXISTS chunks_by_project ON chunks (project_id);

-- Content-addressed vector cache, shared by every project on this host.
-- `recipe` is `<model>:<dim>`: changing either one starts a fresh namespace
-- instead of silently reusing vectors of another shape.
CREATE TABLE IF NOT EXISTS embeddings (
    recipe       TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    dim          INTEGER NOT NULL,
    vec          BLOB NOT NULL,
    created_at   INTEGER NOT NULL,
    PRIMARY KEY (recipe, content_hash)
);

-- Live vectors, used only by the `sqlite` vector backend.
CREATE TABLE IF NOT EXISTS vectors (
    project_id TEXT NOT NULL,
    chunk_id   TEXT NOT NULL,
    dim        INTEGER NOT NULL,
    vec        BLOB NOT NULL,
    path       TEXT NOT NULL,
    lang       TEXT NOT NULL,
    kind       TEXT NOT NULL,
    symbol     TEXT,
    PRIMARY KEY (project_id, chunk_id)
);

CREATE VIRTUAL TABLE IF NOT EXISTS chunks_fts USING fts5 (
    id         UNINDEXED,
    project_id UNINDEXED,
    text,
    symbol,
    path,
    tokenize = 'unicode61 remove_diacritics 2'
);
