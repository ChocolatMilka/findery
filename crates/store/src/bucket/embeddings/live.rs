//! The live set: which chunks of a project have a vector, for the SQLite backend.
//!
//! A row of `vectors` names its vector by content hash and holds what a filter
//! reads. The `live_vectors` view joins it to the cache, where the vector is.

use rusqlite::{Connection, Row, params};

use findery_core::ids::{ChunkId, ContentHash, ProjectId};
use findery_core::model::{ChunkKind, Lang};
use findery_core::traits::{VectorPayload, VectorRecord};
use findery_core::{Error, Result};

use super::cache::cache_vector;
use super::read_vector;
use crate::bucket::sql::{SqlResult, count, first};
use crate::bucket::{Bucket, read_recipe};

/// Every live vector of a project, in the order they sit in the file.
///
/// INTENT: in any other order, a disk that has not cached the file takes three
/// to four times as long. The rows are sorted first, without their vectors, and
/// the vectors are read next.
const SELECT_IN_FILE_ORDER: &str = "
    WITH live AS MATERIALIZED (
        SELECT chunk_id, content_hash, path, lang, kind, symbol, slot
        FROM live_vectors
        WHERE project_id = ?1
        ORDER BY slot
    )
    SELECT live.*, embeddings.vec
    FROM live
    CROSS JOIN embeddings ON embeddings.rowid = live.slot";

const SELECT_ONE: &str = "
    SELECT vec FROM live_vectors
    WHERE project_id = ?1 AND chunk_id = ?2";

const UPSERT: &str = "
    INSERT INTO vectors (project_id, chunk_id, content_hash, path, lang, kind, symbol)
    VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
    ON CONFLICT (project_id, chunk_id) DO UPDATE SET
        content_hash = excluded.content_hash,
        path = excluded.path,
        lang = excluded.lang,
        kind = excluded.kind,
        symbol = excluded.symbol";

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

    /// Writes vectors for the SQLite backend, under the recipe this file records.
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
        const SELECT: &str = "SELECT dim FROM live_vectors WHERE project_id = ?1 LIMIT 1";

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

fn fold_records<T>(
    c: &Connection,
    project: &str,
    mut state: T,
    mut visit: impl FnMut(&mut T, VectorRecord) -> Result<()>,
) -> SqlResult<T> {
    let mut select = c.prepare(SELECT_IN_FILE_ORDER)?;
    for record in select.query_and_then([project], read_record)? {
        visit(&mut state, record?)?;
    }
    Ok(state)
}

fn read_vectors(
    c: &Connection,
    project: &str,
    ids: Vec<ChunkId>,
) -> SqlResult<Vec<(ChunkId, Vec<f32>)>> {
    let mut select = c.prepare(SELECT_ONE)?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        if let Some(vector) = first(&mut select, [project, id.as_str()], read_vector)? {
            found.push((id, vector));
        }
    }
    Ok(found)
}

fn write_records(c: &Connection, project: &str, records: &[VectorRecord]) -> SqlResult<()> {
    let recipe = read_recipe(c)?.ok_or_else(no_recipe)?;
    let tx = c.unchecked_transaction()?;
    for record in records {
        cache_vector(&tx, &recipe, &record.content_hash, &record.vector)?;
        mark_live(&tx, project, record)?;
    }
    tx.commit()?;
    Ok(())
}

fn no_recipe() -> Error {
    Error::Store("this bucket file records no recipe to store vectors under".into())
}

/// Records that a chunk is live, and which cached vector is its own.
fn mark_live(c: &Connection, project: &str, record: &VectorRecord) -> SqlResult<()> {
    let payload = &record.payload;
    c.prepare_cached(UPSERT)?.execute(params![
        project,
        record.id.as_str(),
        record.content_hash.as_str(),
        payload.path,
        payload.lang.as_str(),
        payload.kind.as_str(),
        payload.symbol,
    ])?;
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
        content_hash: ContentHash::from_hex(row.get::<_, String>("content_hash")?),
        vector: read_vector(row)?,
        payload: VectorPayload {
            path: row.get("path")?,
            lang: Lang::parse(&lang).unwrap_or(Lang::Other),
            kind: ChunkKind::parse(&kind).unwrap_or(ChunkKind::Text),
            symbol: row.get("symbol")?,
        },
    })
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

    fn record(id: &ChunkId, text: &str, vector: Vec<f32>, path: &str) -> VectorRecord {
        VectorRecord {
            id: id.clone(),
            content_hash: ContentHash::of(text.as_bytes()),
            vector,
            payload: payload(path),
        }
    }

    async fn claimed_bucket() -> (Bucket, ProjectId) {
        let cat = Bucket::open_in_memory().expect("bucket");
        cat.claim_recipe("mock:2").await.expect("claim");
        (cat, ProjectId::new("demo").expect("id"))
    }

    #[tokio::test]
    async fn chunks_of_one_content_share_one_stored_vector() {
        let (cat, p) = claimed_bucket().await;
        let (a, b) = (
            ChunkId::derive(&p, "a.rs", 0),
            ChunkId::derive(&p, "b.rs", 0),
        );
        let twins = vec![
            record(&a, "same", vec![1.0, 0.0], "a.rs"),
            record(&b, "same", vec![1.0, 0.0], "b.rs"),
        ];
        cat.put_vectors(&p, twins).await.expect("put");

        assert_eq!(cat.count_vectors(&p).await.expect("count"), 2);
        assert_eq!(cat.cache_stats().await.expect("stats"), (1, 8));
        cat.delete_vectors(&p, vec![a]).await.expect("delete");
        let kept = cat.vectors_of(&p, vec![b.clone()]).await.expect("read");
        assert_eq!(kept, [(b, vec![1.0, 0.0])]);
    }

    #[tokio::test]
    async fn gc_keeps_the_only_copy_of_a_live_vector() {
        let (cat, p) = claimed_bucket().await;
        let id = ChunkId::derive(&p, "a.rs", 0);
        cat.put_vectors(&p, vec![record(&id, "live", vec![1.0, 0.0], "a.rs")])
            .await
            .expect("put");
        assert_eq!(cat.gc_embeddings().await.expect("gc"), 0);
    }

    #[tokio::test]
    async fn vectors_are_refused_by_a_file_that_records_no_recipe() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let p = ProjectId::new("demo").expect("id");
        let id = ChunkId::derive(&p, "a.rs", 0);
        let err = cat
            .put_vectors(&p, vec![record(&id, "x", vec![1.0, 0.0], "a.rs")])
            .await
            .expect_err("nothing says which space it belongs to");
        assert_eq!(err.code(), "store");
    }

    #[tokio::test]
    async fn live_vectors_upsert_delete_and_survive_a_reload() {
        let (cat, p) = claimed_bucket().await;
        let id = ChunkId::derive(&p, "a.rs", 0);

        cat.put_vectors(&p, vec![record(&id, "before", vec![1.0, 0.0], "a.rs")])
            .await
            .expect("put");
        cat.put_vectors(&p, vec![record(&id, "after", vec![0.0, 1.0], "b.rs")])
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
