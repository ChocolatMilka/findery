-- Version 2: a vector is stored once, in `embeddings`. A row of `vectors` names it
-- by its content hash instead of carrying a copy.

ALTER TABLE vectors RENAME TO vectors_v1;

-- The live set of each project, used only by the `sqlite` vector backend.
CREATE TABLE vectors (
    project_id   TEXT NOT NULL,
    chunk_id     TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    path         TEXT NOT NULL,
    lang         TEXT NOT NULL,
    kind         TEXT NOT NULL,
    symbol       TEXT,
    PRIMARY KEY (project_id, chunk_id)
);

-- A file that records no recipe cannot say which space its vectors belong to: it
-- keeps none, and its next sync rebuilds them.
INSERT INTO vectors (project_id, chunk_id, content_hash, path, lang, kind, symbol)
SELECT v.project_id, v.chunk_id, c.content_hash, c.path, c.lang, c.kind, c.symbol
FROM vectors_v1 v
JOIN chunks c ON c.id = v.chunk_id
WHERE EXISTS (SELECT 1 FROM meta WHERE key = 'embedding_recipe');

-- A vector the cache lacks is saved there: nothing is ever embedded again.
INSERT INTO embeddings (recipe, content_hash, dim, vec, created_at)
SELECT m.value, v.content_hash, old.dim, old.vec, unixepoch()
FROM vectors v
JOIN vectors_v1 old USING (project_id, chunk_id)
JOIN meta m ON m.key = 'embedding_recipe'
WHERE NOT EXISTS (
    SELECT 1 FROM embeddings e
    WHERE e.recipe = m.value AND e.content_hash = v.content_hash
)
ON CONFLICT (recipe, content_hash) DO NOTHING;

DROP TABLE vectors_v1;

-- The live set with its vectors. `slot` is where the vector sits in the file: read
-- it and use it in one query, since a `VACUUM` may move it.
CREATE VIEW live_vectors AS
SELECT v.*, e.rowid AS slot, e.dim, e.vec
FROM vectors v
JOIN embeddings e
    ON e.recipe = (SELECT value FROM meta WHERE key = 'embedding_recipe')
    AND e.content_hash = v.content_hash;
