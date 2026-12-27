//! The content-addressed vector cache, and the `vectors` table backing the
//! SQLite vector store.
//!
//! INTENT: `embeddings` is keyed by `(recipe, content_hash)` and by nothing
//! else. Re-run a sync, re-clone the repository, reorder a file — the embedded
//! text is identical, so the vector is reused and the GPU stays idle. This
//! single table is what makes a re-sync of an unchanged repository free.
//!
//! The key does NOT survive a change of LOCATION: `content_hash` covers the
//! text that is embedded, which opens on `path: …`. Moving a function to
//! another file re-embeds it, and on purpose — the path is signal.

use std::collections::HashMap;

use rusqlite::{Connection, Row, params};

use findery_core::Result;
use findery_core::ids::{ChunkId, ContentHash, ProjectId};
use findery_core::model::{ChunkKind, Lang};
use findery_core::support::clock::now_unix;
use findery_core::traits::{VectorPayload, VectorRecord};

use super::sql::{SqlResult, count, first};
use super::{Bucket, blob_to_vec, vec_to_blob};

/// The cache: vectors by recipe and content.
impl Bucket {
    /// Looks up already-computed vectors for the given content hashes.
    pub async fn cached_vectors(
        &self,
        recipe: &str,
        hashes: Vec<ContentHash>,
    ) -> Result<HashMap<String, Vec<f32>>> {
        let recipe = recipe.to_string();
        self.with_conn(move |c| read_cached(c, &recipe, &hashes))
            .await
    }

    /// Stores freshly computed vectors under the current recipe.
    pub async fn put_cached_vectors(
        &self,
        recipe: &str,
        items: Vec<(ContentHash, Vec<f32>)>,
    ) -> Result<()> {
        let recipe = recipe.to_string();
        self.with_conn(move |c| write_cached(c, &recipe, &items))
            .await
    }

    /// Drops cached vectors no live chunk refers to any more.
    ///
    /// Not run automatically: the cache is exactly what makes a moved file free
    /// to re-index, so collecting it eagerly would defeat its purpose.
    pub async fn gc_embeddings(&self) -> Result<u64> {
        const DELETE: &str = "DELETE FROM embeddings
             WHERE content_hash NOT IN (SELECT DISTINCT content_hash FROM chunks)";

        self.with_conn(|c| Ok(c.execute(DELETE, [])? as u64)).await
    }

    /// Number of rows in the cache, and the bytes they hold.
    pub async fn cache_stats(&self) -> Result<(u64, u64)> {
        const ROWS: &str = "SELECT count(*) FROM embeddings";
        const BYTES: &str = "SELECT coalesce(sum(length(vec)), 0) FROM embeddings";

        self.with_conn(|c| Ok((count(c, ROWS, [])?, count(c, BYTES, [])?)))
            .await
    }
}

/// The `vectors` table: the live vectors of each project.
impl Bucket {
    /// Hands every live vector of a project to `visit`, one at a time, and
    /// returns the state it built.
    ///
    /// INTENT: a fold rather than a `Vec` of rows. A large project is hundreds
    /// of megabytes of `f32`, and the matrix built from them keeps a quarter.
    pub async fn fold_vectors<T, F>(&self, project: &ProjectId, state: T, visit: F) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, VectorRecord) -> Result<()> + Send + 'static,
    {
        let project = project.to_string();
        self.with_conn(move |c| fold_records(c, &project, state, visit))
            .await
    }

    /// The stored vectors of `ids`. An id with no vector is absent from the
    /// answer.
    pub async fn vectors_of(
        &self,
        project: &ProjectId,
        ids: Vec<ChunkId>,
    ) -> Result<Vec<(ChunkId, Vec<f32>)>> {
        let project = project.to_string();
        self.with_conn(move |c| read_vectors(c, &project, ids))
            .await
    }

    /// Writes vectors for the SQLite backend.
    pub async fn put_vectors(&self, project: &ProjectId, records: Vec<VectorRecord>) -> Result<()> {
        let project = project.to_string();
        self.with_conn(move |c| write_records(c, &project, &records))
            .await
    }

    /// Evicts vectors by chunk id, returning how many existed.
    pub async fn delete_vectors(&self, project: &ProjectId, ids: Vec<ChunkId>) -> Result<u64> {
        let project = project.to_string();
        self.with_conn(move |c| delete_records(c, &project, &ids))
            .await
    }

    /// Drops every vector of a project.
    pub async fn clear_vectors(&self, project: &ProjectId) -> Result<()> {
        const DELETE: &str = "DELETE FROM vectors WHERE project_id = ?1";

        let project = project.to_string();
        self.with_conn(move |c| {
            c.execute(DELETE, [&project])?;
            Ok(())
        })
        .await
    }

    /// Width of a project's stored vectors, `None` when it has none. They all
    /// share it: the store refuses to mix two.
    pub async fn vector_width(&self, project: &ProjectId) -> Result<Option<usize>> {
        const SELECT: &str = "SELECT dim FROM vectors WHERE project_id = ?1 LIMIT 1";

        let project = project.to_string();
        self.with_conn(move |c| {
            first(&mut c.prepare(SELECT)?, [&project], |row| {
                Ok(row.get::<_, i64>("dim")? as usize)
            })
        })
        .await
    }

    /// Live vector count of a project.
    pub async fn count_vectors(&self, project: &ProjectId) -> Result<u64> {
        const COUNT: &str = "SELECT count(*) FROM vectors WHERE project_id = ?1";

        let project = project.to_string();
        self.with_conn(move |c| count(c, COUNT, [&project])).await
    }
}

fn read_cached(
    c: &Connection,
    recipe: &str,
    hashes: &[ContentHash],
) -> SqlResult<HashMap<String, Vec<f32>>> {
    let mut select =
        c.prepare("SELECT vec FROM embeddings WHERE recipe = ?1 AND content_hash = ?2")?;
    let mut found = HashMap::with_capacity(hashes.len());
    for hash in hashes {
        if let Some(vector) = first(&mut select, [recipe, hash.as_str()], read_vector)? {
            found.insert(hash.to_string(), vector);
        }
    }
    Ok(found)
}

fn write_cached(c: &Connection, recipe: &str, items: &[(ContentHash, Vec<f32>)]) -> SqlResult<()> {
    const INSERT: &str = "INSERT INTO embeddings (recipe, content_hash, dim, vec, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(recipe, content_hash) DO NOTHING";

    let now = now_unix();
    let tx = c.unchecked_transaction()?;
    for (hash, vector) in items {
        let (dim, blob) = (vector.len() as i64, vec_to_blob(vector));
        tx.prepare_cached(INSERT)?
            .execute(params![recipe, hash.as_str(), dim, blob, now])?;
    }
    tx.commit()?;
    Ok(())
}

fn fold_records<T>(
    c: &Connection,
    project: &str,
    mut state: T,
    mut visit: impl FnMut(&mut T, VectorRecord) -> Result<()>,
) -> SqlResult<T> {
    const SELECT: &str = "SELECT chunk_id, vec, path, lang, kind, symbol
         FROM vectors WHERE project_id = ?1";

    for record in c.prepare(SELECT)?.query_and_then([project], read_record)? {
        visit(&mut state, record?)?;
    }
    Ok(state)
}

fn read_vectors(
    c: &Connection,
    project: &str,
    ids: Vec<ChunkId>,
) -> SqlResult<Vec<(ChunkId, Vec<f32>)>> {
    let mut select =
        c.prepare("SELECT vec FROM vectors WHERE project_id = ?1 AND chunk_id = ?2")?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(vector) = first(&mut select, [project, id.as_str()], read_vector)? {
            found.push((id, vector));
        }
    }
    Ok(found)
}

fn write_records(c: &Connection, project: &str, records: &[VectorRecord]) -> SqlResult<()> {
    const UPSERT: &str = "INSERT INTO vectors
             (project_id, chunk_id, dim, vec, path, lang, kind, symbol)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
         ON CONFLICT(project_id, chunk_id) DO UPDATE SET
             dim = excluded.dim, vec = excluded.vec, path = excluded.path,
             lang = excluded.lang, kind = excluded.kind, symbol = excluded.symbol";

    let tx = c.unchecked_transaction()?;
    for record in records {
        let payload = &record.payload;
        tx.prepare_cached(UPSERT)?.execute(params![
            project,
            record.id.as_str(),
            record.vector.len() as i64,
            vec_to_blob(&record.vector),
            payload.path,
            payload.lang.as_str(),
            payload.kind.as_str(),
            payload.symbol,
        ])?;
    }
    tx.commit()?;
    Ok(())
}

fn delete_records(c: &Connection, project: &str, ids: &[ChunkId]) -> SqlResult<u64> {
    const DELETE: &str = "DELETE FROM vectors WHERE project_id = ?1 AND chunk_id = ?2";

    let tx = c.unchecked_transaction()?;
    let mut removed = 0;
    for id in ids {
        removed += tx.prepare_cached(DELETE)?.execute([project, id.as_str()])?;
    }
    tx.commit()?;
    Ok(removed as u64)
}

fn read_record(row: &Row<'_>) -> SqlResult<VectorRecord> {
    let lang: String = row.get("lang")?;
    let kind: String = row.get("kind")?;
    Ok(VectorRecord {
        id: ChunkId::from_hex(row.get::<_, String>("chunk_id")?),
        vector: read_vector(row)?,
        payload: VectorPayload {
            path: row.get("path")?,
            lang: Lang::parse(&lang).unwrap_or(Lang::Other),
            kind: ChunkKind::parse(&kind).unwrap_or(ChunkKind::Text),
            symbol: row.get("symbol")?,
        },
    })
}

/// Decodes the `vec` column straight from SQLite's own buffer.
fn read_vector(row: &Row<'_>) -> SqlResult<Vec<f32>> {
    let blob = row
        .get_ref("vec")?
        .as_blob()
        .map_err(rusqlite::Error::from)?;
    Ok(blob_to_vec(blob)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(path: &str) -> VectorPayload {
        VectorPayload {
            path: path.into(),
            lang: Lang::Rust,
            kind: ChunkKind::Function,
            symbol: Some("f".into()),
        }
    }

    #[tokio::test]
    async fn the_cache_is_keyed_by_recipe_and_content_only() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let h = ContentHash::of(b"fn main() {}");
        cat.put_cached_vectors("qwen3:4", vec![(h.clone(), vec![1.0, 0.0, 0.0, 0.0])])
            .await
            .expect("put");

        let hit = cat
            .cached_vectors("qwen3:4", vec![h.clone()])
            .await
            .expect("get");
        assert_eq!(hit.get(h.as_str()), Some(&vec![1.0, 0.0, 0.0, 0.0]));

        // A different recipe is a different namespace, never a stale reuse.
        let miss = cat.cached_vectors("openai:4", vec![h]).await.expect("get");
        assert!(miss.is_empty());
    }

    #[tokio::test]
    async fn gc_only_removes_unreferenced_vectors() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let h = ContentHash::of(b"orphan");
        cat.put_cached_vectors("r", vec![(h, vec![0.0; 4])])
            .await
            .expect("put");
        assert_eq!(cat.cache_stats().await.expect("stats").0, 1);
        assert_eq!(cat.gc_embeddings().await.expect("gc"), 1);
        assert_eq!(cat.cache_stats().await.expect("stats").0, 0);
    }

    #[tokio::test]
    async fn live_vectors_upsert_delete_and_survive_a_reload() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let p = ProjectId::new("demo").expect("id");
        let id = ChunkId::derive(&p, "a.rs", 0);

        cat.put_vectors(
            &p,
            vec![VectorRecord {
                id: id.clone(),
                vector: vec![1.0, 0.0],
                payload: payload("a.rs"),
            }],
        )
        .await
        .expect("put");
        cat.put_vectors(
            &p,
            vec![VectorRecord {
                id: id.clone(),
                vector: vec![0.0, 1.0],
                payload: payload("b.rs"),
            }],
        )
        .await
        .expect("upsert");

        let loaded = cat
            .fold_vectors(&p, Vec::new(), |all, record| {
                all.push(record);
                Ok(())
            })
            .await
            .expect("load");
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].payload.path, "b.rs");
        assert_eq!(loaded[0].vector, vec![0.0, 1.0]);

        let unknown = ChunkId::derive(&p, "gone.rs", 0);
        let found = cat
            .vectors_of(&p, vec![unknown, id.clone()])
            .await
            .expect("read");
        assert_eq!(found, vec![(id.clone(), vec![0.0, 1.0])]);

        assert_eq!(cat.delete_vectors(&p, vec![id]).await.expect("delete"), 1);
        assert_eq!(cat.count_vectors(&p).await.expect("count"), 0);
    }
}
