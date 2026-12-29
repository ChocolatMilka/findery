//! The cache: every vector ever computed, by recipe and content.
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

use rusqlite::{Connection, params};

use findery_core::Result;
use findery_core::ids::ContentHash;
use findery_core::support::clock::now_unix;

use super::{read_vector, vec_to_blob};
use crate::bucket::Bucket;
use crate::bucket::sql::{SqlResult, count, first};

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

    /// Drops cached vectors that neither a chunk nor the live set refers to any
    /// more. The live set counts: the cache holds the only copy of its vectors.
    ///
    /// Not run automatically: the cache is exactly what makes a moved file free
    /// to re-index, so collecting it eagerly would defeat its purpose.
    pub async fn gc_embeddings(&self) -> Result<u64> {
        const DELETE: &str = "DELETE FROM embeddings
             WHERE content_hash NOT IN (SELECT content_hash FROM chunks)
               AND content_hash NOT IN (SELECT content_hash FROM vectors)";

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
    let tx = c.unchecked_transaction()?;
    for (hash, vector) in items {
        cache_vector(&tx, recipe, hash, vector)?;
    }
    tx.commit()?;
    Ok(())
}

/// Caches one vector; a content already cached keeps the vector it has.
pub(super) fn cache_vector(
    c: &Connection,
    recipe: &str,
    hash: &ContentHash,
    vector: &[f32],
) -> SqlResult<()> {
    const INSERT: &str = "INSERT INTO embeddings (recipe, content_hash, dim, vec, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(recipe, content_hash) DO NOTHING";

    let dim = vector.len() as i64;
    let blob = vec_to_blob(vector);
    c.prepare_cached(INSERT)?
        .execute(params![recipe, hash.as_str(), dim, blob, now_unix()])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
