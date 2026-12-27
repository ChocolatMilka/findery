//! Finding the code a project holds more than once.

use findery_core::api::{DuplicatesRequest, DuplicatesResponse};
use findery_core::model::{Lang, SearchFilter};

use super::*;

/// A function long enough to be compared, said twice with other comments.
const BACKOFF: &str = "pub fn backoff(attempt: u32, base: u64) -> u64 {\n    \
    let capped = attempt.min(6);\n    let delay = base << capped;\n    \
    let jitter = delay / 4;\n    delay + jitter\n}\n";

const UNRELATED: &str = "pub struct Palette {\n    pub red: u8,\n    pub green: u8,\n    \
    pub blue: u8,\n    pub alpha: f32,\n}\n";

struct Fixture {
    idx: Arc<Indexer>,
    id: ProjectId,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

/// A synced project of `files`, under a daemon configured with `extra`.
async fn synced(files: &[(&str, String)], extra: &str) -> Fixture {
    let data = tempfile::tempdir().expect("data dir");
    let root = tempfile::tempdir().expect("project dir");
    for (path, text) in files {
        let path = root.path().join(path);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
    let idx = boot(&config(data.path(), extra)).await;
    let id = register(&idx, root.path(), "demo").await;
    sync(&idx, &id).await;
    Fixture {
        idx,
        id,
        _dirs: (data, root),
    }
}

/// The same function in two crates, beside a type that resembles neither.
async fn copied() -> Fixture {
    let files = [
        ("src/net.rs", format!("/// Grows the wait.\n{BACKOFF}")),
        ("src/ui.rs", UNRELATED.to_string()),
        (
            "tools/retry.rs",
            format!("/// Waits a bit more.\n{BACKOFF}"),
        ),
    ];
    synced(&files, "").await
}

async fn found(fixture: &Fixture, request: DuplicatesRequest) -> DuplicatesResponse {
    let answer = fixture.idx.duplicates(&fixture.id, &request).await;
    answer.expect("duplicates")
}

/// Copies by their words alone: the mock's vectors are hashes, and say nothing
/// of the meaning.
fn loosely() -> DuplicatesRequest {
    DuplicatesRequest {
        min_similarity: Some(-1.0),
        ..DuplicatesRequest::default()
    }
}

#[tokio::test]
async fn a_function_written_twice_is_one_group_and_the_rest_is_left_alone() {
    let fixture = copied().await;
    let answer = found(&fixture, loosely()).await;
    assert_eq!((answer.total, answer.compared), (1, 3));
    let paths: Vec<_> = answer.groups[0].copies.iter().map(|c| &c.path).collect();
    assert_eq!(paths, ["src/net.rs", "tools/retry.rs"]);
    assert_eq!(answer.groups[0].overlap, 1.0, "comments are not compared");
}

#[tokio::test]
async fn three_copies_are_one_group_not_three_pairs() {
    let files = ["a.rs", "b.rs", "c.rs"].map(|path| (path, BACKOFF.to_string()));
    let answer = found(&synced(&files, "").await, loosely()).await;
    assert_eq!(answer.total, 1);
    assert_eq!(answer.groups[0].copies.len(), 3);
}

#[tokio::test]
async fn a_path_a_language_and_a_length_narrow_what_is_compared() {
    let fixture = copied().await;
    let by_path = SearchFilter {
        paths: vec!["src/**".into()],
        ..SearchFilter::default()
    };
    let by_lang = SearchFilter {
        langs: vec![Lang::Python],
        ..SearchFilter::default()
    };
    for (filter, compared) in [(by_path, 2), (by_lang, 0)] {
        let answer = found(
            &fixture,
            DuplicatesRequest {
                filter,
                ..loosely()
            },
        )
        .await;
        assert_eq!((answer.total, answer.compared), (0, compared));
    }
    let long = DuplicatesRequest {
        min_lines: Some(50),
        ..loosely()
    };
    assert_eq!(found(&fixture, long).await.compared, 0);
}

#[tokio::test]
async fn the_limit_cuts_the_groups_and_the_total_still_counts_them() {
    let request = DuplicatesRequest {
        limit: Some(0),
        ..loosely()
    };
    let answer = found(&copied().await, request).await;
    assert_eq!((answer.groups.len(), answer.total), (0, 1));
}

#[tokio::test]
async fn a_project_too_large_to_compare_is_refused_with_the_way_out() {
    let files = ["a.rs", "b.rs", "c.rs"].map(|path| (path, BACKOFF.to_string()));
    let fixture = synced(&files, "[search]\nmax_duplicate_chunks = 2\n").await;
    let err = error_of(fixture.idx.duplicates(&fixture.id, &loosely()).await);
    assert_eq!(err.code(), "invalid");
    assert!(err.to_string().contains("narrow with a path"), "{err}");
}

#[tokio::test]
async fn a_threshold_out_of_range_is_refused_before_anything_is_read() {
    let fixture = copied().await;
    for bad in [1.5, f32::NAN] {
        let overlap = DuplicatesRequest {
            min_overlap: Some(bad),
            ..DuplicatesRequest::default()
        };
        let similarity = DuplicatesRequest {
            min_similarity: Some(bad),
            ..DuplicatesRequest::default()
        };
        for (request, name) in [(overlap, "min_overlap"), (similarity, "min_similarity")] {
            let err = error_of(fixture.idx.duplicates(&fixture.id, &request).await);
            assert!(err.to_string().contains(name), "{err}");
        }
    }
}
