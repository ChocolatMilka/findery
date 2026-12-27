//! Every pair of copies in a corpus, by comparing each row with those after it.
//!
//! INTENT: the work grows with the square of the project, so it is spread over
//! the cores, and `search.max_duplicate_chunks` bounds it.

use std::panic::resume_unwind;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use super::Limits;
use super::corpus::Corpus;

/// Most copies one row is paired with. Generated code can repeat a chunk
/// thousands of times, and naming a few dozen says it as well.
const MAX_COPIES: usize = 64;

/// Two rows that are copies of one another, `a` before `b`.
#[derive(Clone, Copy, Debug)]
pub(super) struct Pair {
    pub(super) a: usize,
    pub(super) b: usize,
    pub(super) similarity: f32,
    pub(super) overlap: f32,
}

impl Pair {
    /// Close on both counts ranks above very close on one.
    fn score(&self) -> f32 {
        self.similarity * self.overlap
    }
}

/// Every pair within the limits, the most alike first.
pub(super) fn pairs(corpus: &Corpus, limits: Limits) -> Vec<Pair> {
    let cores = thread::available_parallelism().map_or(1, |n| n.get());
    // Rows are handed out one by one: the first is compared with every other,
    // the last with none, so equal shares would leave most cores waiting.
    let next = AtomicUsize::new(0);
    let mut found = thread::scope(|scope| {
        let workers: Vec<_> = (0..cores)
            .map(|_| scope.spawn(|| work(corpus, limits, &next)))
            .collect();
        workers
            .into_iter()
            .flat_map(|worker| match worker.join() {
                Ok(pairs) => pairs,
                Err(cause) => resume_unwind(cause),
            })
            .collect::<Vec<_>>()
    });
    found.sort_by(|x, y| {
        y.score()
            .total_cmp(&x.score())
            .then_with(|| (x.a, x.b).cmp(&(y.a, y.b)))
    });
    found
}

fn work(corpus: &Corpus, limits: Limits, next: &AtomicUsize) -> Vec<Pair> {
    let mut found = Vec::new();
    loop {
        let row = next.fetch_add(1, Ordering::Relaxed);
        if row >= corpus.len() {
            return found;
        }
        let copies =
            (row + 1..corpus.len()).filter_map(|other| compare(corpus, limits, row, other));
        found.extend(copies.take(MAX_COPIES));
    }
}

/// The two rows as a pair, when they are copies. The vectors rule out nearly
/// everything, so the words are only read for what is left.
fn compare(corpus: &Corpus, limits: Limits, a: usize, b: usize) -> Option<Pair> {
    let similarity = corpus.similarity(a, b);
    if similarity < limits.similarity || corpus.intersect(a, b) {
        return None;
    }
    let overlap = corpus.overlap(a, b);
    (overlap >= limits.overlap).then_some(Pair {
        a,
        b,
        similarity,
        overlap,
    })
}

#[cfg(test)]
mod tests {
    use findery_core::ids::{ChunkId, ContentHash, ProjectId};
    use findery_core::model::filter::CompiledFilter;
    use findery_core::model::{Chunk, ChunkKind, Lang, SearchFilter};

    use super::*;

    const LIMITS: Limits = Limits {
        similarity: 0.8,
        overlap: 0.5,
        lines: 1,
        chunks: 1_000,
    };

    /// Lines `start` to `start + 9` of `path`, saying `text`.
    fn chunk(path: &str, start: u32, text: &str) -> Chunk {
        let project = ProjectId::new("demo").expect("id");
        Chunk {
            id: ChunkId::derive(&project, path, start),
            project,
            path: path.into(),
            lang: Lang::Rust,
            ordinal: start,
            kind: ChunkKind::Function,
            symbol: None,
            breadcrumb: None,
            start_line: start,
            end_line: start + 9,
            content_hash: ContentHash::of(text.as_bytes()),
            text: text.into(),
        }
    }

    fn corpus(chunks: Vec<(Chunk, [f32; 2])>) -> Corpus {
        let everything = CompiledFilter::new(&SearchFilter::default()).expect("filter");
        let mut corpus = Corpus::new(everything, LIMITS.lines, LIMITS.chunks);
        for (chunk, vector) in chunks {
            corpus.add(chunk, Some(vector.to_vec())).expect("added");
        }
        corpus
    }

    fn rows(corpus: &Corpus) -> Vec<(usize, usize)> {
        pairs(corpus, LIMITS).iter().map(|p| (p.a, p.b)).collect()
    }

    #[test]
    fn a_pair_needs_the_meaning_and_the_words() {
        let corpus = corpus(vec![
            (chunk("a.rs", 1, "let x = one + two"), [1.0, 0.0]),
            (chunk("b.rs", 1, "let y = one + two"), [1.0, 0.1]),
            (chunk("same_words.rs", 1, "let x = one + two"), [0.0, 1.0]),
            (chunk("same_meaning.rs", 1, "return sum"), [1.0, 0.0]),
        ]);
        assert_eq!(rows(&corpus), [(0, 1)]);
    }

    #[test]
    fn lines_shared_by_two_chunks_of_a_file_are_not_a_copy() {
        let corpus = corpus(vec![
            (chunk("a.rs", 1, "same text"), [1.0, 0.0]),
            (chunk("a.rs", 5, "same text"), [1.0, 0.0]),
            (chunk("a.rs", 40, "same text"), [1.0, 0.0]),
        ]);
        assert_eq!(rows(&corpus), [(0, 2), (1, 2)]);
    }

    #[test]
    fn the_most_alike_pair_comes_first() {
        let corpus = corpus(vec![
            (chunk("a.rs", 1, "a b c d"), [1.0, 0.0]),
            (chunk("b.rs", 1, "a b c x"), [1.0, 0.0]),
            (chunk("c.rs", 1, "a b c d"), [1.0, 0.0]),
        ]);
        assert_eq!(rows(&corpus)[0], (0, 2));
    }

    #[test]
    fn a_chunk_repeated_without_end_is_paired_a_bounded_number_of_times() {
        let many = (0..200).map(|n| (chunk(&format!("{n}.rs"), 1, "same"), [1.0, 0.0]));
        let corpus = corpus(many.collect());
        assert!(pairs(&corpus, LIMITS).len() <= 200 * MAX_COPIES);
    }
}
