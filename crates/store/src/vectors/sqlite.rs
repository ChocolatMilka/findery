//! SQLite-backed vector store: durable `f32` rows, a quantized matrix in RAM.
//!
//! INTENT: for a codebase index, an ANN structure is over-engineering. A scan
//! of every chunk lands in a few milliseconds — under the latency floor of the
//! agent asking the question — with zero extra services. When a corpus outgrows
//! that, the Qdrant backend takes over behind the same trait.
//!
//! A search runs in two steps:
//!
//! 1. the **matrix**, one byte per dimension, names a shortlist twice as long
//!    as what was asked;
//! 2. the **exact** vectors of that shortlist, read from the bucket, give the
//!    scores and the order that are returned.
//!
//! The matrix is a cache rebuilt on demand, so a crash loses nothing.

use std::collections::HashMap;

use parking_lot::RwLock;
use tokio::sync::Mutex;

use findery_core::ids::{ChunkId, ProjectId};
use findery_core::model::filter::CompiledFilter;
use findery_core::model::{ScoredChunk, SearchFilter};
use findery_core::traits::{VectorRecord, VectorStore};
use findery_core::{Error, Result};

use super::kernel::cosine;
use super::matrix::Matrix;
use crate::bucket::Bucket;

/// Rows shortlisted per result asked for. Quantization only ever swaps close
/// neighbours: at 2, the measured recall is that of the exact scan
/// (`.claude/docs/store/README.md` §2).
const SHORTLIST_FACTOR: usize = 2;

pub struct SqliteVectorStore {
    bucket: Bucket,
    /// The projects searched since the daemon started.
    matrices: RwLock<HashMap<ProjectId, Matrix>>,
    /// Held by whoever loads a matrix or writes the table behind it, one at a
    /// time: a load never misses a write, and the legs of a search, which start
    /// together, load a cold project once.
    turn: Mutex<()>,
}

impl SqliteVectorStore {
    pub fn new(bucket: Bucket) -> Self {
        Self {
            bucket,
            matrices: RwLock::new(HashMap::new()),
            turn: Mutex::new(()),
        }
    }

    /// Loads a project's matrix if it is not in RAM yet. Only a search needs
    /// one: a write to a cold project leaves it cold.
    async fn warm(&self, project: &ProjectId, dim: usize) -> Result<()> {
        if self.is_warm(project) {
            return Ok(());
        }
        let _turn = self.turn.lock().await;
        if self.is_warm(project) {
            return Ok(());
        }

        let matrix = self.load(project, dim).await?;
        tracing::info!(
            project = %project,
            vectors = matrix.len(),
            dim,
            mb = matrix.code_bytes() / 1_000_000,
            "vector matrix warm"
        );
        self.matrices.write().insert(project.clone(), matrix);
        Ok(())
    }

    fn is_warm(&self, project: &ProjectId) -> bool {
        self.matrices.read().contains_key(project)
    }

    /// Refuses `dim` where the project holds vectors of another width: scored
    /// against each other, they would be a silent wrong answer.
    async fn check_width(&self, project: &ProjectId, dim: usize) -> Result<()> {
        match self.bucket.vector_width(project).await? {
            Some(stored) => same_width(project, stored, dim),
            None => Ok(()),
        }
    }

    /// Reads a project's vectors into a matrix, one row at a time: the exact
    /// vectors are never all in RAM, not even while it loads.
    async fn load(&self, project: &ProjectId, dim: usize) -> Result<Matrix> {
        let rows = self.bucket.count_vectors(project).await? as usize;
        let empty = Matrix::with_capacity(dim, rows);
        let owner = project.clone();
        self.bucket
            .fold_vectors(project, empty, move |matrix, record| {
                same_width(&owner, record.vector.len(), dim)?;
                matrix.upsert(&record.id, record.payload, &record.vector);
                Ok(())
            })
            .await
    }

    /// Names the candidates of a search: none when the project was dropped since
    /// it was loaded.
    fn shortlist(
        &self,
        project: &ProjectId,
        query: &[f32],
        limit: usize,
        filter: &CompiledFilter,
    ) -> Result<Vec<ChunkId>> {
        let matrices = self.matrices.read();
        let Some(matrix) = matrices.get(project) else {
            return Ok(Vec::new());
        };
        same_width(project, matrix.dim(), query.len())?;
        Ok(matrix.shortlist(query, limit, filter))
    }

    /// Scores `shortlist` on its exact vectors, best first.
    async fn rank(
        &self,
        project: &ProjectId,
        query: &[f32],
        shortlist: Vec<ChunkId>,
    ) -> Result<Vec<ScoredChunk>> {
        let exact = self.bucket.vectors_of(project, shortlist).await?;
        let mut ranked = Vec::with_capacity(exact.len());
        for (id, vector) in exact {
            let score = cosine(query, &vector);
            ranked.push(ScoredChunk { id, score });
        }
        // Ties broken by id: the same query always answers in the same order.
        ranked.sort_unstable_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.id.cmp(&b.id)));
        Ok(ranked)
    }
}

/// Refuses vectors of `found` dimensions where the project holds `stored`:
/// another embedding space, not a broken store, so a 409 with the repair.
fn same_width(project: &ProjectId, stored: usize, found: usize) -> Result<()> {
    if stored != found {
        return Err(Error::width_mismatch(project, stored, found));
    }
    Ok(())
}

#[async_trait::async_trait]
impl VectorStore for SqliteVectorStore {
    fn backend(&self) -> &'static str {
        "sqlite"
    }

    async fn ensure_project(&self, project: &ProjectId, dim: usize) -> Result<()> {
        self.check_width(project, dim).await
    }

    async fn drop_project(&self, project: &ProjectId) -> Result<()> {
        let _turn = self.turn.lock().await;
        self.bucket.clear_vectors(project).await?;
        self.matrices.write().remove(project);
        Ok(())
    }

    async fn upsert(&self, project: &ProjectId, records: &[VectorRecord]) -> Result<()> {
        let Some(first) = records.first() else {
            return Ok(());
        };
        let dim = first.vector.len();
        if let Some(odd) = records.iter().find(|r| r.vector.len() != dim) {
            return Err(Error::Store(format!(
                "upsert mixes {dim}-dim and {}-dim vectors",
                odd.vector.len()
            )));
        }

        let _turn = self.turn.lock().await;
        self.check_width(project, dim).await?;
        // Copied: the write runs on the blocking pool, which borrows nothing.
        self.bucket.put_vectors(project, records.to_vec()).await?;
        if let Some(matrix) = self.matrices.write().get_mut(project) {
            for r in records {
                matrix.upsert(&r.id, r.payload.clone(), &r.vector);
            }
        }
        Ok(())
    }

    async fn delete(&self, project: &ProjectId, ids: &[ChunkId]) -> Result<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let _turn = self.turn.lock().await;
        let removed = self.bucket.delete_vectors(project, ids.to_vec()).await?;
        if let Some(matrix) = self.matrices.write().get_mut(project) {
            for id in ids {
                matrix.remove(id);
            }
        }
        Ok(removed)
    }

    async fn search(
        &self,
        project: &ProjectId,
        query: &[f32],
        k: usize,
        filter: &SearchFilter,
    ) -> Result<Vec<ScoredChunk>> {
        if k == 0 {
            return Ok(Vec::new());
        }
        let filter = CompiledFilter::new(filter)?;
        self.warm(project, query.len()).await?;

        let shortlist = self.shortlist(project, query, k * SHORTLIST_FACTOR, &filter)?;
        let mut ranked = self.rank(project, query, shortlist).await?;
        ranked.truncate(k);
        Ok(ranked)
    }

    async fn count(&self, project: &ProjectId) -> Result<u64> {
        if let Some(matrix) = self.matrices.read().get(project) {
            return Ok(matrix.len() as u64);
        }
        self.bucket.count_vectors(project).await
    }
}

#[cfg(test)]
mod tests {
    use findery_core::ids::ContentHash;
    use findery_core::model::{ChunkKind, Lang};
    use findery_core::traits::VectorPayload;

    use super::*;
    use crate::bucket::vec_to_blob;

    fn payload(path: &str, kind: ChunkKind) -> VectorPayload {
        VectorPayload {
            path: path.into(),
            lang: Lang::Rust,
            kind,
            symbol: Some("f".into()),
        }
    }

    fn record(p: &ProjectId, path: &str, ordinal: u32, v: Vec<f32>) -> VectorRecord {
        VectorRecord {
            id: ChunkId::derive(p, path, ordinal),
            content_hash: ContentHash::of(&vec_to_blob(&v)),
            vector: v,
            payload: payload(path, ChunkKind::Function),
        }
    }

    async fn claimed_bucket() -> Bucket {
        let bucket = Bucket::open_in_memory().expect("bucket");
        bucket.claim_recipe("mock:2").await.expect("claim");
        bucket
    }

    async fn store() -> (SqliteVectorStore, ProjectId) {
        (
            SqliteVectorStore::new(claimed_bucket().await),
            ProjectId::new("demo").expect("id"),
        )
    }

    #[tokio::test]
    async fn search_ranks_by_cosine_and_respects_k() {
        let (s, p) = store().await;
        s.upsert(
            &p,
            &[
                record(&p, "a.rs", 0, vec![1.0, 0.0]),
                record(&p, "b.rs", 0, vec![0.0, 1.0]),
                record(&p, "c.rs", 0, vec![0.9, 0.1]),
            ],
        )
        .await
        .expect("upsert");

        let hits = s
            .search(&p, &[1.0, 0.0], 2, &SearchFilter::default())
            .await
            .expect("search");
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].id, ChunkId::derive(&p, "a.rs", 0));
        assert!(hits[0].score >= hits[1].score);
        assert!((hits[0].score - 1.0).abs() < 1e-5);
    }

    #[tokio::test]
    async fn an_unnormalized_query_still_scores_as_cosine() {
        let (s, p) = store().await;
        s.upsert(&p, &[record(&p, "a.rs", 0, vec![3.0, 4.0])])
            .await
            .expect("upsert");
        let hits = s
            .search(&p, &[30.0, 40.0], 1, &SearchFilter::default())
            .await
            .expect("search");
        assert!((hits[0].score - 1.0).abs() < 1e-5);
    }

    #[tokio::test]
    async fn filters_apply_before_scoring() {
        let (s, p) = store().await;
        s.upsert(
            &p,
            &[
                record(&p, "src/a.rs", 0, vec![1.0, 0.0]),
                record(&p, "docs/b.rs", 0, vec![1.0, 0.0]),
            ],
        )
        .await
        .expect("upsert");

        let filter = SearchFilter {
            paths: vec!["docs/**".into()],
            ..Default::default()
        };
        let hits = s
            .search(&p, &[1.0, 0.0], 10, &filter)
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, ChunkId::derive(&p, "docs/b.rs", 0));
    }

    #[tokio::test]
    async fn a_warm_matrix_follows_every_write() {
        let (s, p) = store().await;
        let gone = record(&p, "a.rs", 0, vec![1.0, 0.0]);
        let kept = record(&p, "b.rs", 0, vec![0.0, 1.0]);
        s.upsert(&p, &[gone.clone(), kept.clone()])
            .await
            .expect("upsert");
        s.warm(&p, 2).await.expect("warm");

        assert_eq!(s.delete(&p, &[gone.id]).await.expect("delete"), 1);
        let added = record(&p, "c.rs", 0, vec![1.0, 0.0]);
        s.upsert(&p, std::slice::from_ref(&added))
            .await
            .expect("upsert");

        assert_eq!(s.count(&p).await.expect("count"), 2);
        let hits = s
            .search(&p, &[1.0, 0.0], 10, &SearchFilter::default())
            .await
            .expect("search");
        let found: Vec<ChunkId> = hits.into_iter().map(|hit| hit.id).collect();
        assert_eq!(found, [added.id, kept.id]);
    }

    #[tokio::test]
    async fn the_matrix_survives_a_cold_restart() {
        let cat = claimed_bucket().await;
        let p = ProjectId::new("demo").expect("id");
        let first = SqliteVectorStore::new(cat.clone());
        first
            .upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");

        let second = SqliteVectorStore::new(cat);
        let hits = second
            .search(&p, &[1.0, 0.0], 5, &SearchFilter::default())
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
    }

    /// A width the stored vectors do not have is another embedding space: a
    /// conflict the user resolves, with the repair in the message — and never
    /// `--full`, which keeps every stored vector and meets the old width again.
    #[tokio::test]
    async fn a_dimension_mismatch_is_refused_loudly() {
        let (s, p) = store().await;
        s.upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");
        let err = s
            .search(&p, &[1.0, 0.0, 0.0], 5, &SearchFilter::default())
            .await
            .expect_err("must refuse");
        assert_eq!(err.code(), "recipe_mismatch");
        assert_eq!(err.http_status(), 409);
        assert!(!err.to_string().contains("--full"), "{err}");
    }

    /// The same refusal without a matrix in RAM: the width is read from the
    /// table.
    #[tokio::test]
    async fn a_cold_project_of_another_width_is_refused() {
        let cat = claimed_bucket().await;
        let p = ProjectId::new("demo").expect("id");
        SqliteVectorStore::new(cat.clone())
            .upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");

        let restarted = SqliteVectorStore::new(cat);
        let err = restarted
            .ensure_project(&p, 3)
            .await
            .expect_err("2-dim rows under a 3-dim embedder");
        assert_eq!(err.code(), "recipe_mismatch");
        assert!(err.to_string().contains("findery rm -p demo"), "{err}");
    }

    /// An upsert of another width into a warm matrix is refused before it is
    /// written, rather than stored beside rows it cannot be compared with.
    #[tokio::test]
    async fn an_off_width_upsert_into_a_warm_matrix_is_refused() {
        let (s, p) = store().await;
        s.upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");
        s.warm(&p, 2).await.expect("warm");
        let err = s
            .upsert(&p, &[record(&p, "b.rs", 0, vec![1.0, 0.0, 0.0])])
            .await
            .expect_err("must refuse");
        assert_eq!(err.code(), "recipe_mismatch");
        assert_eq!(s.count(&p).await.expect("count"), 1);
    }

    #[tokio::test]
    async fn dropping_a_project_empties_both_matrix_and_table() {
        let (s, p) = store().await;
        s.upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");
        s.warm(&p, 2).await.expect("warm");
        s.drop_project(&p).await.expect("drop");
        assert!(!s.is_warm(&p));
        assert_eq!(s.count(&p).await.expect("count"), 0);
    }

    /// `count` close neighbours, the same at each run: one direction, and a
    /// little of another that differs from row to row.
    fn neighbours(count: u32) -> Vec<Vec<f32>> {
        let coordinate = |row: u32, column: u32| {
            let shared = (column as f32).sin();
            let own = ((row * 7919 + column * row * 31) as f32).sin();
            shared + 0.1 * own
        };
        (0..count)
            .map(|row| (0..64).map(|column| coordinate(row, column)).collect())
            .collect()
    }

    /// Quantization only names the shortlist: what is returned must be what a
    /// scan of the exact vectors would return, scores included.
    #[tokio::test]
    async fn a_search_answers_like_an_exact_scan() {
        let (s, p) = store().await;
        let vectors = neighbours(500);
        let records: Vec<VectorRecord> = (0..)
            .zip(&vectors)
            .map(|(n, vector)| record(&p, "a.rs", n, vector.clone()))
            .collect();
        s.upsert(&p, &records).await.expect("upsert");

        for query in vectors.iter().step_by(50) {
            let mut exact: Vec<f32> = vectors.iter().map(|v| cosine(query, v)).collect();
            exact.sort_unstable_by(|a, b| b.total_cmp(a));

            let hits = s
                .search(&p, query, 10, &SearchFilter::default())
                .await
                .expect("search");
            let scores: Vec<f32> = hits.iter().map(|hit| hit.score).collect();
            assert_eq!(scores, exact[..10]);
        }
    }

    /// The bug this locks: every leg of a search loaded the cold project. The
    /// two searches wait for a load in progress, here one that finds nothing:
    /// had either loaded again, it would have found the stored vector.
    #[tokio::test]
    async fn searches_waiting_for_a_load_do_not_load_again() {
        let (s, p) = store().await;
        s.upsert(&p, &[record(&p, "a.rs", 0, vec![1.0, 0.0])])
            .await
            .expect("upsert");

        let filter = SearchFilter::default();
        let turn = s.turn.lock().await;
        let load_ends = async {
            tokio::task::yield_now().await;
            let loaded = Matrix::with_capacity(2, 0);
            s.matrices.write().insert(p.clone(), loaded);
            drop(turn);
        };
        let (first, second, ()) = tokio::join!(
            s.search(&p, &[1.0, 0.0], 1, &filter),
            s.search(&p, &[1.0, 0.0], 1, &filter),
            load_ends,
        );
        assert!(first.expect("first leg").is_empty());
        assert!(second.expect("second leg").is_empty());
    }

    /// The bug this locks: syncing a project nobody searches loaded it in RAM.
    #[tokio::test]
    async fn writing_to_a_cold_project_leaves_it_cold() {
        let (s, p) = store().await;
        s.ensure_project(&p, 2).await.expect("ensure");
        let kept = record(&p, "a.rs", 0, vec![1.0, 0.0]);
        let gone = record(&p, "b.rs", 0, vec![0.0, 1.0]);
        s.upsert(&p, &[kept.clone(), gone.clone()])
            .await
            .expect("upsert");
        s.delete(&p, &[gone.id]).await.expect("delete");
        assert!(!s.is_warm(&p));

        let hits = s
            .search(&p, &[1.0, 0.0], 5, &SearchFilter::default())
            .await
            .expect("search");
        assert!(s.is_warm(&p));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, kept.id);
    }
}
