//! What a bucket weighs on disk, and what the daemon gives back.

use findery_core::ids::ContentHash;

use super::*;

/// Cached vectors nothing refers to, large enough to be worth compacting.
fn twelve_unused_megabytes() -> Vec<(ContentHash, Vec<f32>)> {
    (0..12u8)
        .map(|n| (ContentHash::of(&[n]), vec![0.5; 256 * 1024]))
        .collect()
}

#[tokio::test]
async fn the_daemon_gives_back_the_space_its_buckets_no_longer_use() {
    let (data, proj) = (tempfile::tempdir().expect("data"), project_dir());
    let idx = boot(&config(data.path(), "")).await;
    let id = register(&idx, proj.path(), "demo").await;
    sync(&idx, &id).await;

    let lease = idx.lease(&id, crate::Access::Write).await.expect("lease");
    let bucket = lease.writer().expect("member").bucket.clone();
    drop(lease);
    bucket
        .put_cached_vectors("gone:1", twelve_unused_megabytes())
        .await
        .expect("fill");
    bucket.gc_embeddings().await.expect("empty");
    assert!(bucket.disk_bytes().await > 12_000_000);

    idx.reclaim_disk().await;
    assert!(bucket.disk_bytes().await < 1_000_000);
    assert_eq!(sync(&idx, &id).await.embeddings_computed, 0);
    let found = idx
        .search(&query(&id, "retry", SearchMode::Vector))
        .await
        .expect("search");
    assert!(!found.hits.is_empty());
}

#[tokio::test]
async fn a_closed_daemon_has_nothing_left_to_compact() {
    let data = tempfile::tempdir().expect("data");
    let idx = boot(&config(data.path(), "")).await;
    idx.close().await.expect("close");
    idx.reclaim_disk().await;
}
