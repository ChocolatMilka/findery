//! One project's vectors in RAM, quantized to one byte per dimension: what a
//! query scans to find its candidates.
//!
//! INTENT: the matrices are most of the daemon's memory, one per project
//! searched since it started, so every choice here is about their size. The
//! exact vectors stay on disk, and the caller ranks the shortlist with them.

use std::collections::HashMap;
use std::sync::Arc;

use findery_core::ids::ChunkId;
use findery_core::model::filter::CompiledFilter;
use findery_core::traits::VectorPayload;

use super::kernel::{dot, quantize};

/// A full matrix grows by this fraction of its rows. `Vec` would double, and
/// leave up to half of a matrix of hundreds of megabytes allocated and empty.
const GROWTH_DIVISOR: usize = 8;

/// Smallest growth, so that a first index does not reallocate at every file.
const MIN_GROWTH_ROWS: usize = 256;

pub(super) struct Matrix {
    dim: usize,
    /// `rows.len() * dim` codes, row-major and contiguous.
    codes: Vec<i8>,
    /// What each row holds; `None` for a deleted one, waiting in `free`.
    rows: Vec<Option<Row>>,
    row_of: HashMap<Arc<str>, usize>,
    /// Deleted rows, reused before the matrix grows.
    free: Vec<usize>,
}

struct Row {
    /// Shared with the key of `row_of`.
    id: Arc<str>,
    payload: VectorPayload,
    /// Turns this row's codes back into a unit vector.
    scale: f32,
}

impl Matrix {
    /// An empty matrix with room for exactly `rows` vectors.
    pub(super) fn with_capacity(dim: usize, rows: usize) -> Self {
        Self {
            dim,
            codes: Vec::with_capacity(rows * dim),
            rows: Vec::with_capacity(rows),
            row_of: HashMap::with_capacity(rows),
            free: Vec::new(),
        }
    }

    pub(super) fn dim(&self) -> usize {
        self.dim
    }

    pub(super) fn len(&self) -> usize {
        self.row_of.len()
    }

    /// Bytes allocated for the codes, spare capacity included.
    pub(super) fn code_bytes(&self) -> usize {
        self.codes.capacity()
    }

    /// Inserts or replaces a vector, which must be `dim` wide.
    pub(super) fn upsert(&mut self, id: &ChunkId, payload: VectorPayload, vector: &[f32]) {
        let (id, row) = self.claim_row(id);
        let start = row * self.dim;
        let scale = quantize(vector, &mut self.codes[start..start + self.dim]);
        self.rows[row] = Some(Row { id, payload, scale });
    }

    pub(super) fn remove(&mut self, id: &ChunkId) {
        if let Some(row) = self.row_of.remove(id.as_str()) {
            self.rows[row] = None;
            self.free.push(row);
        }
    }

    /// The `limit` rows closest to `query` among those the filter accepts, best
    /// first — by their quantized score, so close neighbours may be swapped.
    pub(super) fn shortlist(
        &self,
        query: &[f32],
        limit: usize,
        filter: &CompiledFilter,
    ) -> Vec<ChunkId> {
        let mut codes = vec![0; self.dim];
        // The query's own scale multiplies every score alike: it ranks nothing.
        quantize(query, &mut codes);

        let accepts_all = filter.is_pass_through();
        let mut best = TopK::new(limit);
        for (at, row) in self.rows.iter().enumerate() {
            let Some(row) = row else { continue };
            if accepts_all || filter.matches(&row.payload) {
                let start = at * self.dim;
                let score = dot(&self.codes[start..start + self.dim], &codes);
                best.offer(score as f32 * row.scale, row);
            }
        }
        best.into_descending()
            .map(|row| ChunkId::from_hex(&*row.id))
            .collect()
    }

    /// The row of `id`: its own, a deleted one, or a new one at the end.
    fn claim_row(&mut self, id: &ChunkId) -> (Arc<str>, usize) {
        if let Some((id, row)) = self.row_of.get_key_value(id.as_str()) {
            return (Arc::clone(id), *row);
        }
        let row = self.free.pop().unwrap_or_else(|| self.append_row());
        let id: Arc<str> = Arc::from(id.as_str());
        self.row_of.insert(Arc::clone(&id), row);
        (id, row)
    }

    fn append_row(&mut self) -> usize {
        let row = self.rows.len();
        let needed = self.codes.len() + self.dim;
        if needed > self.codes.capacity() {
            let extra = (row / GROWTH_DIVISOR).max(MIN_GROWTH_ROWS);
            self.codes.reserve_exact(extra * self.dim);
        }
        self.codes.resize(needed, 0);
        self.rows.push(None);
        row
    }
}

/// The `limit` best-scored items seen, whatever the number offered.
struct TopK<T> {
    limit: usize,
    /// Ascending by score, so the weakest survivor is always the first.
    items: Vec<(f32, T)>,
}

impl<T> TopK<T> {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            items: Vec::new(),
        }
    }

    fn offer(&mut self, score: f32, item: T) {
        if self.items.len() < self.limit {
            self.insert(score, item);
            return;
        }
        // Nearly every row of a scan stops here, on a single comparison.
        match self.items.first() {
            Some((weakest, _)) if score > *weakest => {
                self.items.remove(0);
                self.insert(score, item);
            }
            _ => {}
        }
    }

    fn insert(&mut self, score: f32, item: T) {
        let at = self.items.partition_point(|(kept, _)| *kept < score);
        self.items.insert(at, (score, item));
    }

    fn into_descending(self) -> impl Iterator<Item = T> {
        self.items.into_iter().rev().map(|(_, item)| item)
    }
}

#[cfg(test)]
mod tests {
    use findery_core::model::{ChunkKind, Lang, SearchFilter};

    use super::*;

    fn id(n: usize) -> ChunkId {
        ChunkId::from_hex(format!("{n:064x}"))
    }

    fn payload() -> VectorPayload {
        VectorPayload {
            path: "a.rs".into(),
            lang: Lang::Rust,
            kind: ChunkKind::Function,
            symbol: None,
        }
    }

    fn everything() -> CompiledFilter {
        CompiledFilter::new(&SearchFilter::default()).expect("an empty filter compiles")
    }

    /// The bug this locks: growing row by row through `Vec` doubled the
    /// allocation, leaving up to half of it empty.
    #[test]
    fn a_growing_matrix_never_holds_much_more_than_its_rows() {
        let (dim, rows) = (8, 10_000);
        let mut matrix = Matrix::with_capacity(dim, 0);
        for n in 0..rows {
            matrix.upsert(&id(n), payload(), &[1.0; 8]);
        }
        let used = rows * dim;
        assert!(matrix.code_bytes() <= used + used / GROWTH_DIVISOR + MIN_GROWTH_ROWS * dim);
    }

    #[test]
    fn a_matrix_loaded_at_its_known_size_allocates_exactly_that() {
        let mut matrix = Matrix::with_capacity(2, 100);
        for n in 0..100 {
            matrix.upsert(&id(n), payload(), &[1.0, 0.0]);
        }
        assert_eq!(matrix.code_bytes(), 200);
    }

    #[test]
    fn a_deleted_row_is_reused_and_never_found() {
        let mut matrix = Matrix::with_capacity(2, 2);
        matrix.upsert(&id(1), payload(), &[1.0, 0.0]);
        matrix.upsert(&id(2), payload(), &[0.0, 1.0]);

        matrix.remove(&id(1));
        assert_eq!(matrix.shortlist(&[1.0, 0.0], 5, &everything()), [id(2)]);

        matrix.upsert(&id(3), payload(), &[1.0, 0.0]);
        assert_eq!(matrix.rows.len(), 2);
        assert_eq!(matrix.shortlist(&[1.0, 0.0], 1, &everything()), [id(3)]);
    }

    #[test]
    fn replacing_a_vector_moves_it_without_adding_a_row() {
        let mut matrix = Matrix::with_capacity(2, 2);
        matrix.upsert(&id(1), payload(), &[1.0, 0.0]);
        matrix.upsert(&id(2), payload(), &[0.9, 0.1]);
        matrix.upsert(&id(1), payload(), &[0.0, 1.0]);

        assert_eq!(matrix.len(), 2);
        assert_eq!(matrix.shortlist(&[1.0, 0.0], 1, &everything()), [id(2)]);
    }

    #[test]
    fn topk_keeps_the_best_scores_in_descending_order() {
        let mut best = TopK::new(3);
        for score in [0.1f32, 0.9, 0.5, 0.95, 0.2] {
            best.offer(score, score);
        }
        assert_eq!(best.into_descending().collect::<Vec<_>>(), [0.95, 0.9, 0.5]);
    }

    #[test]
    fn topk_of_nothing_keeps_nothing() {
        let mut best = TopK::new(0);
        best.offer(1.0, ());
        assert_eq!(best.into_descending().count(), 0);
    }
}
