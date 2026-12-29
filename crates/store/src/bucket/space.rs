//! The disk space a bucket file holds, and giving back what it no longer uses.
//!
//! SQLite keeps the pages of deleted rows inside the file, for the rows to come.
//! That is right after an ordinary sync, and wrong after a project was removed or
//! a migration dropped half of the file: only `VACUUM` makes the file smaller.

use std::path::Path;

use rusqlite::Connection;

use findery_core::{Error, Result};

use super::Bucket;
use super::sql::{SqlResult, count};
use crate::files::journal;

/// Less than this is never worth rewriting a file for.
const MIN_UNUSED_BYTES: u64 = 8 * 1024 * 1024;

/// One part in ten: below that share, the next syncs reuse the space anyway.
const MIN_UNUSED_SHARE: u64 = 10;

impl Bucket {
    /// Rewrites the file without its unused pages when they are worth it, and
    /// returns the bytes given back to the disk: `0` when there was nothing to
    /// do.
    ///
    /// Queries wait meanwhile, and the disk needs room for two more copies of the
    /// file. A failure loses nothing.
    pub async fn reclaim(&self) -> Result<u64> {
        let path = self.path.clone();
        self.with_conn(move |c| {
            if !worth_reclaiming(c)? {
                return Ok(0);
            }
            let before = file_bytes(c)?;
            compact(c, &path)?;
            Ok(before.saturating_sub(file_bytes(c)?))
        })
        .await
    }
}

/// Rewrites the file, then folds the journal the rewrite sits in back into it:
/// only then does the file shrink.
fn compact(c: &Connection, path: &Path) -> SqlResult<()> {
    c.execute_batch("VACUUM")?;
    let folded = journal::checkpoint_truncate(c)?;
    if !folded.complete() {
        return Err(Error::Store(folded.describe(path)).into());
    }
    Ok(())
}

fn worth_reclaiming(c: &Connection) -> SqlResult<bool> {
    let unused = count(c, "PRAGMA freelist_count", [])? * page_bytes(c)?;
    Ok(unused >= MIN_UNUSED_BYTES && unused >= file_bytes(c)? / MIN_UNUSED_SHARE)
}

fn file_bytes(c: &Connection) -> SqlResult<u64> {
    Ok(count(c, "PRAGMA page_count", [])? * page_bytes(c)?)
}

fn page_bytes(c: &Connection) -> SqlResult<u64> {
    count(c, "PRAGMA page_size", [])
}

#[cfg(test)]
mod tests {
    use findery_core::ids::ContentHash;

    use super::*;

    /// A bucket file whose cache holds `megabytes` nothing refers to.
    async fn bucket_with_cache(dir: &Path, megabytes: usize) -> Bucket {
        let bucket = Bucket::open(dir).expect("bucket");
        let vectors = (0..megabytes)
            .map(|n| (ContentHash::of(&n.to_le_bytes()), vec![0.5; 256 * 1024]))
            .collect();
        bucket
            .put_cached_vectors("mock:1", vectors)
            .await
            .expect("fill");
        bucket
    }

    #[tokio::test]
    async fn space_left_by_deleted_rows_goes_back_to_the_disk() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bucket = bucket_with_cache(dir.path(), 12).await;
        bucket.set_meta("k", "v").await.expect("write");
        bucket.gc_embeddings().await.expect("empty the cache");

        let freed = bucket.reclaim().await.expect("reclaim");
        assert!(freed > 12_000_000, "{freed}");
        assert!(bucket.disk_bytes().await < 1_000_000);
        assert_eq!(bucket.get_meta("k").await.expect("read"), Some("v".into()));
        assert_eq!(bucket.reclaim().await.expect("again"), 0);
    }

    /// Another process reading the file keeps the journal from being folded back:
    /// the space is not given back yet, and saying it was would be a lie.
    #[tokio::test]
    async fn a_file_another_connection_reads_is_not_reported_as_compacted() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bucket = bucket_with_cache(dir.path(), 12).await;
        bucket.gc_embeddings().await.expect("empty the cache");
        bucket
            .with_conn(|c| Ok(c.busy_timeout(std::time::Duration::ZERO)?))
            .await
            .expect("no wait");

        let reader = Connection::open(bucket.path()).expect("open");
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM embeddings;")
            .expect("read");
        let err = bucket.reclaim().await.expect_err("the reader holds it");
        assert!(
            err.to_string().contains("could not be folded back"),
            "{err}"
        );

        drop(reader);
        bucket.close().await.expect("close");
        let left = std::fs::metadata(bucket.path()).expect("file").len();
        assert!(left < 1_000_000, "the close folds it back: {left}");
    }

    #[tokio::test]
    async fn a_little_unused_space_is_left_for_the_next_sync() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bucket = bucket_with_cache(dir.path(), 2).await;
        bucket.gc_embeddings().await.expect("empty the cache");
        assert_eq!(bucket.reclaim().await.expect("reclaim"), 0);
    }

    #[tokio::test]
    async fn a_closed_bucket_is_not_rewritten() {
        let bucket = Bucket::open_in_memory().expect("bucket");
        bucket.close().await.expect("close");
        let err = bucket.reclaim().await.expect_err("closed");
        assert_eq!(err.code(), "not_found");
    }
}
