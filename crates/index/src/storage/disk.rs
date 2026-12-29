//! Giving back the disk space the open buckets no longer use.

use findery_store::Bucket;

use crate::Indexer;

impl Indexer {
    /// Compacts every open bucket file that is worth it, one at a time. A file
    /// that cannot be compacted keeps serving as it is.
    ///
    /// INTENT: not a boot step. A large file takes seconds, so the daemon calls
    /// this once it answers; only the queries on that file wait.
    pub async fn reclaim_disk(&self) {
        for file in self.open_files() {
            reclaim(&file).await;
        }
    }

    /// Every bucket file open now. A family closed meanwhile has none.
    fn open_files(&self) -> Vec<Bucket> {
        let families = self.families.read();
        families
            .values()
            .filter_map(|family| family.row_sources().ok())
            .flatten()
            .collect()
    }
}

async fn reclaim(file: &Bucket) {
    let path = file.path().display();
    match file.reclaim().await {
        Ok(0) => {}
        Ok(freed) => tracing::info!(%path, mb = freed / 1_000_000, "disk space given back"),
        Err(e) => tracing::warn!(%path, error = %e, "unused disk space could not be given back"),
    }
}
