//! The chunks being compared, held as little as the comparison needs: one byte
//! per dimension, the words as hashes, and where each chunk is.

use std::hash::{DefaultHasher, Hash, Hasher};

use findery_core::api::DuplicateCopy;
use findery_core::model::Chunk;
use findery_core::model::filter::CompiledFilter;
use findery_core::traits::VectorPayload;
use findery_core::{Error, Result};

use findery_store::vectors::kernel::{dot, quantize};

/// How a line that is only a comment starts. Two copies often keep their code
/// and reword what is said about it.
const COMMENT_MARKS: [&str; 5] = ["//", "/*", "* ", "*/", "#"];

/// Everything a scan compares. Rows follow the order of the files, so the same
/// index always gives the same answer.
pub(super) struct Corpus {
    filter: CompiledFilter,
    min_lines: u32,
    max_chunks: usize,
    /// `items.len() * dim` codes, row-major.
    codes: Vec<i8>,
    dim: usize,
    items: Vec<Item>,
    without_vector: usize,
}

struct Item {
    place: DuplicateCopy,
    /// Turns this row's codes back into a unit vector.
    scale: f32,
    /// Hashes of its words, sorted, each as often as it is written.
    words: Vec<u32>,
}

impl Corpus {
    pub(super) fn new(filter: CompiledFilter, min_lines: u32, max_chunks: usize) -> Self {
        Self {
            filter,
            min_lines,
            max_chunks,
            codes: Vec::new(),
            dim: 0,
            items: Vec::new(),
            without_vector: 0,
        }
    }

    /// Takes in one chunk of the project, when it is one to compare.
    pub(super) fn add(&mut self, chunk: Chunk, vector: Option<Vec<f32>>) -> Result<()> {
        let words = words_of(&chunk.text);
        let lines = chunk.end_line.saturating_sub(chunk.start_line) + 1;
        let (payload, place) = split(chunk);
        if lines < self.min_lines || !self.filter.matches(&payload) {
            return Ok(());
        }
        let Some(vector) = vector else {
            self.without_vector += 1;
            return Ok(());
        };
        if self.items.len() == self.max_chunks {
            return Err(Error::Invalid(format!(
                "more than {} chunks to compare with one another; narrow with a path, a language \
                 or a scope, or raise `search.max_duplicate_chunks`",
                self.max_chunks
            )));
        }
        let scale = self.push_codes(&vector)?;
        self.items.push(Item {
            place,
            scale,
            words,
        });
        Ok(())
    }

    fn push_codes(&mut self, vector: &[f32]) -> Result<f32> {
        if self.items.is_empty() {
            self.dim = vector.len();
        }
        if vector.len() != self.dim {
            return Err(Error::Store(format!(
                "vectors of {} and {} dimensions are cached under one recipe",
                self.dim,
                vector.len()
            )));
        }
        let start = self.codes.len();
        self.codes.resize(start + self.dim, 0);
        Ok(quantize(vector, &mut self.codes[start..]))
    }

    pub(super) fn len(&self) -> usize {
        self.items.len()
    }

    /// Chunks left out because the cache holds no vector for them.
    pub(super) fn without_vector(&self) -> usize {
        self.without_vector
    }

    pub(super) fn place(&self, row: usize) -> &DuplicateCopy {
        &self.items[row].place
    }

    /// Cosine of two rows, to within a hundredth.
    pub(super) fn similarity(&self, a: usize, b: usize) -> f32 {
        let product = dot(self.codes_of(a), self.codes_of(b)) as f32;
        product * self.items[a].scale * self.items[b].scale
    }

    /// Share of their words two rows have in common, from 0 to 1.
    pub(super) fn overlap(&self, a: usize, b: usize) -> f32 {
        let (a, b) = (&self.items[a].words, &self.items[b].words);
        let written = a.len() + b.len();
        if written == 0 {
            return 0.0;
        }
        (2 * shared(a, b)) as f32 / written as f32
    }

    /// Whether two rows are partly the same lines of the same file: an item and
    /// what it contains, or two windows of a long one.
    pub(super) fn intersect(&self, a: usize, b: usize) -> bool {
        let (a, b) = (self.place(a), self.place(b));
        a.path == b.path && a.start_line <= b.end_line && b.start_line <= a.end_line
    }

    fn codes_of(&self, row: usize) -> &[i8] {
        &self.codes[row * self.dim..(row + 1) * self.dim]
    }
}

/// What the filter reads of a chunk, and what the answer says of it.
fn split(chunk: Chunk) -> (VectorPayload, DuplicateCopy) {
    let place = DuplicateCopy {
        path: chunk.path.clone(),
        start_line: chunk.start_line,
        end_line: chunk.end_line,
        lang: chunk.lang,
        kind: chunk.kind,
        symbol: chunk.breadcrumb.or_else(|| chunk.symbol.clone()),
    };
    let payload = VectorPayload {
        path: chunk.path,
        lang: chunk.lang,
        kind: chunk.kind,
        symbol: chunk.symbol,
    };
    (payload, place)
}

fn words_of(text: &str) -> Vec<u32> {
    let mut words = Vec::new();
    for line in text.lines().filter(|line| !is_comment(line)) {
        let split = line.split(|c: char| !c.is_alphanumeric() && c != '_');
        words.extend(split.filter(|word| !word.is_empty()).map(hash));
    }
    words.sort_unstable();
    words
}

fn is_comment(line: &str) -> bool {
    let line = line.trim_start();
    COMMENT_MARKS.iter().any(|mark| line.starts_with(mark))
}

fn hash(word: &str) -> u32 {
    let mut hasher = DefaultHasher::new();
    word.hash(&mut hasher);
    hasher.finish() as u32
}

/// How many entries two sorted lists have in common, repeats included.
fn shared(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut count) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                count += 1;
                i += 1;
                j += 1;
            }
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reworded_comment_does_not_make_two_copies_differ() {
        let one = words_of("/// Adds one.\nfn add(n: u32) -> u32 {\n    n + 1\n}");
        let two = words_of("// Another story.\nfn add(n: u32) -> u32 {\n    n + 1\n}");
        assert_eq!(one, two);
        assert!(!one.is_empty());
    }

    #[test]
    fn a_word_written_twice_is_shared_twice_only_if_both_repeat_it() {
        let (twice, once) = (words_of("a a b"), words_of("a b"));
        assert_eq!(shared(&twice, &twice), 3);
        assert_eq!(shared(&twice, &once), 2);
        assert_eq!(shared(&once, &words_of("c")), 0);
    }
}
