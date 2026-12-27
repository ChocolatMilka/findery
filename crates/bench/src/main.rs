//! Measures the brute-force scan behind the `sqlite` vector backend.
//!
//! INTENT: "is a full scan fast enough?" is the one design question in this
//! repository that must never be answered from intuition. Run it yourself:
//!
//! ```text
//! cargo run -p findery-bench --release          # 1024 and 2560 dimensions
//! cargo run -p findery-bench --release -- 768   # one width
//! ```
//!
//! Debug numbers are meaningless here — the kernel lives or dies on
//! autovectorization, which only the release profile enables.

use std::hint::black_box;
use std::time::Instant;

use findery_store::vectors::kernel::{dot, quantize};

const CHUNKS: [usize; 3] = [10_000, 50_000, 200_000];
const DEFAULT_DIMS: [usize; 2] = [1024, 2560];

/// Scans timed per measurement; the fastest is kept, the least disturbed by
/// whatever else the machine was doing.
const RUNS: usize = 5;

fn main() {
    if cfg!(debug_assertions) {
        eprintln!("warning: debug build — run with `cargo run -p findery-bench --release`.\n");
    }

    let asked = std::env::args().nth(1).and_then(|dim| dim.parse().ok());
    let dims = asked.map_or(DEFAULT_DIMS.to_vec(), |dim| vec![dim]);

    println!(
        "{:>9} {:>10} {:>12} {:>13} {:>13} {:>14}",
        "chunks", "dimensions", "RAM f32 (MB)", "RAM int8 (MB)", "scan f32 (ms)", "scan int8 (ms)"
    );
    for dim in dims {
        for chunks in CHUNKS {
            measure(chunks, dim);
        }
    }
    println!(
        "\nint8 is what ships: a query scans every chunk of ONE project, then ranks \
         its shortlist on the exact vectors."
    );
}

/// Times one corpus size, as full `f32` rows and as `int8` codes.
fn measure(chunks: usize, dim: usize) {
    let mut seed = 42;
    let corpus: Vec<f32> = (0..chunks * dim).map(|_| next_float(&mut seed)).collect();
    let query: Vec<f32> = (0..dim).map(|_| next_float(&mut seed)).collect();

    let mut codes = vec![0i8; corpus.len()];
    for (row, vector) in codes.chunks_mut(dim).zip(corpus.chunks(dim)) {
        quantize(vector, row);
    }
    let mut query_codes = vec![0i8; dim];
    quantize(&query, &mut query_codes);

    let f32_ms = fastest_scan(&corpus, &query, dot_f32);
    let i8_ms = fastest_scan(&codes, &query_codes, dot);
    let megabytes = |bytes: usize| bytes as f64 / 1e6;
    println!(
        "{chunks:>9} {dim:>10} {:>12.0} {:>13.0} {f32_ms:>13.1} {i8_ms:>14.1}",
        megabytes(corpus.len() * size_of::<f32>()),
        megabytes(codes.len()),
    );
}

/// Milliseconds the fastest of [`RUNS`] scans took to score every row.
fn fastest_scan<T, S>(rows: &[T], query: &[T], score: fn(&[T], &[T]) -> S) -> f64 {
    let mut fastest = f64::INFINITY;
    for _ in 0..RUNS {
        let start = Instant::now();
        for row in rows.chunks_exact(query.len()) {
            black_box(score(row, query));
        }
        fastest = fastest.min(start.elapsed().as_secs_f64() * 1000.0);
    }
    fastest
}

/// The baseline: a dot product of full vectors, its eight accumulators there
/// because LLVM may not reorder a sum of `f32` by itself.
fn dot_f32(a: &[f32], b: &[f32]) -> f32 {
    let (a_blocks, a_tail) = a.as_chunks::<8>();
    let (b_blocks, b_tail) = b.as_chunks::<8>();
    let mut lanes = [0.0f32; 8];
    for (a, b) in a_blocks.iter().zip(b_blocks) {
        for ((lane, x), y) in lanes.iter_mut().zip(a).zip(b) {
            *lane += x * y;
        }
    }
    let tail: f32 = a_tail.iter().zip(b_tail).map(|(x, y)| x * y).sum();
    lanes.iter().sum::<f32>() + tail
}

/// Deterministic pseudo-random floats: the distribution is irrelevant, only the
/// memory traffic matters.
fn next_float(state: &mut u64) -> f32 {
    *state = state
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(1_442_695_040_888_963_407);
    ((*state >> 33) as f32 / (1u64 << 31) as f32) - 0.5
}
