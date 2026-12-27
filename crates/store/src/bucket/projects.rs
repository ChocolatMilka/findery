//! Project and file records: the state incremental sync compares against disk.

use std::collections::HashMap;

use rusqlite::{Connection, Row, params};

use findery_core::ids::{ContentHash, ProjectId};
use findery_core::model::{FileRecord, Lang, Origin, Project, ProjectSpec};
use findery_core::support::clock::now_unix;
use findery_core::{Error, Result};

use super::Bucket;
use super::sql::{SqlResult, count, first};

/// Every column [`read_project`] needs.
const PROJECT_SELECT: &str =
    "SELECT id, name, spec_json, host_root, created_at, updated_at FROM projects";

impl Bucket {
    /// Creates or replaces a project definition.
    pub async fn put_project(&self, project: &Project) -> Result<()> {
        let project = project.clone();
        self.with_conn(move |c| write_project(c, &project)).await
    }

    /// Fetches one project, or `None` when it was never registered.
    pub async fn get_project(&self, id: &ProjectId) -> Result<Option<Project>> {
        let (id, bucket) = (id.to_string(), self.name.clone());
        let query = format!("{PROJECT_SELECT} WHERE id = ?1");
        self.with_conn(move |c| {
            first(&mut c.prepare(&query)?, [&id], |row| {
                read_project(row, &bucket)
            })
        })
        .await
    }

    /// Same as [`Bucket::get_project`] but turns absence into an error, which
    /// is what every route that operates on a named project wants.
    pub async fn require_project(&self, id: &ProjectId) -> Result<Project> {
        self.get_project(id)
            .await?
            .ok_or_else(|| Error::NotFound(format!("project `{id}`")))
    }

    /// Lists projects, most recently updated first.
    pub async fn list_projects(&self) -> Result<Vec<Project>> {
        let bucket = self.name.clone();
        let query = format!("{PROJECT_SELECT} ORDER BY updated_at DESC");
        self.with_conn(move |c| {
            c.prepare(&query)?
                .query_and_then([], |row| read_project(row, &bucket))?
                .collect()
        })
        .await
    }

    /// Removes a project and everything attached to it, in one transaction.
    ///
    /// The vector backend is purged separately by the caller: this method owns
    /// the bucket, not the store.
    pub async fn delete_project(&self, id: &ProjectId) -> Result<bool> {
        let id = id.to_string();
        self.with_conn(move |c| delete_everything(c, &id)).await
    }

    /// Stamps the end of a successful sync.
    pub async fn touch_sync(&self, id: &ProjectId) -> Result<()> {
        const UPDATE: &str = "UPDATE projects SET last_sync_at = ?2 WHERE id = ?1";

        let id = id.to_string();
        self.with_conn(move |c| {
            c.execute(UPDATE, params![id, now_unix()])?;
            Ok(())
        })
        .await
    }

    /// Every known file of a project, keyed by relative path.
    pub async fn file_map(&self, id: &ProjectId) -> Result<HashMap<String, FileRecord>> {
        let id = id.to_string();
        self.with_conn(move |c| read_files(c, &id)).await
    }

    /// Inserts or updates one file record.
    pub async fn put_file(&self, project: &ProjectId, file: &FileRecord) -> Result<()> {
        let (project, file) = (project.to_string(), file.clone());
        self.with_conn(move |c| write_file(c, &project, &file))
            .await
    }

    /// Drops a file record. Chunks are removed separately, by the caller that
    /// also owns removing their vectors.
    pub async fn delete_file_record(&self, project: &ProjectId, path: &str) -> Result<bool> {
        const DELETE: &str = "DELETE FROM files WHERE project_id = ?1 AND path = ?2";

        let (project, path) = (project.to_string(), path.to_string());
        self.with_conn(move |c| Ok(c.execute(DELETE, [&project, &path])? > 0))
            .await
    }

    /// Project and chunk counts for the whole bucket.
    ///
    /// INTENT: what `GET /v1/buckets` reports, so it must count rows, not
    /// files: a bucket with three projects and no chunks is a created-but-
    /// unindexed one, and the two numbers say so.
    pub async fn totals(&self) -> Result<(u64, u64)> {
        const PROJECTS: &str = "SELECT count(*) FROM projects";
        const CHUNKS: &str = "SELECT count(*) FROM chunks";

        self.with_conn(|c| Ok((count(c, PROJECTS, [])?, count(c, CHUNKS, [])?)))
            .await
    }

    /// The project's languages with their chunk counts, most chunks first —
    /// what an intent's `{codebase}` names. Read from `files`, which carries a
    /// chunk count per file, rather than by scanning `chunks`.
    pub async fn lang_mix(&self, project: &ProjectId) -> Result<Vec<(Lang, u64)>> {
        let project = project.to_string();
        self.with_conn(move |c| read_lang_mix(c, &project)).await
    }

    /// File and chunk counts plus the last sync timestamp: zeros and `None` for
    /// a project this bucket does not hold.
    pub async fn counts(&self, project: &ProjectId) -> Result<(u64, u64, Option<i64>)> {
        const FILES: &str = "SELECT count(*) FROM files WHERE project_id = ?1";
        const CHUNKS: &str = "SELECT count(*) FROM chunks WHERE project_id = ?1";
        // `max` answers one row whether the project exists or not.
        const LAST_SYNC: &str = "SELECT max(last_sync_at) FROM projects WHERE id = ?1";

        let id = project.to_string();
        self.with_conn(move |c| {
            let last_sync = c.query_row(LAST_SYNC, [&id], |row| row.get(0))?;
            Ok((count(c, FILES, [&id])?, count(c, CHUNKS, [&id])?, last_sync))
        })
        .await
    }
}

fn write_project(c: &Connection, project: &Project) -> SqlResult<()> {
    const UPSERT: &str = "INSERT INTO projects
             (id, name, spec_json, host_root, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET
             name = excluded.name, spec_json = excluded.spec_json,
             host_root = excluded.host_root, updated_at = excluded.updated_at";

    let spec = serde_json::to_string(&project.spec).map_err(Error::from)?;
    c.execute(
        UPSERT,
        params![
            project.id.as_str(),
            project.name,
            spec,
            project.host_root,
            project.created_at,
            now_unix(),
        ],
    )?;
    Ok(())
}

fn delete_everything(c: &Connection, project: &str) -> SqlResult<bool> {
    let tx = c.unchecked_transaction()?;
    for table in ["chunks_fts", "chunks", "files", "vectors"] {
        let delete = format!("DELETE FROM {table} WHERE project_id = ?1");
        tx.execute(&delete, [project])?;
    }
    let removed = tx.execute("DELETE FROM projects WHERE id = ?1", [project])?;
    tx.commit()?;
    Ok(removed > 0)
}

fn read_files(c: &Connection, project: &str) -> SqlResult<HashMap<String, FileRecord>> {
    const SELECT: &str = "SELECT path, lang, origin, content_hash, size, mtime_ns, chunk_count,
             indexed_at
         FROM files WHERE project_id = ?1";

    let mut files = HashMap::new();
    for file in c.prepare(SELECT)?.query_and_then([project], read_file)? {
        let file = file?;
        files.insert(file.path.clone(), file);
    }
    Ok(files)
}

fn write_file(c: &Connection, project: &str, file: &FileRecord) -> SqlResult<()> {
    const UPSERT: &str = "INSERT INTO files
             (project_id, path, lang, origin, content_hash, size, mtime_ns, chunk_count,
              indexed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
         ON CONFLICT(project_id, path) DO UPDATE SET
             lang = excluded.lang, origin = excluded.origin,
             content_hash = excluded.content_hash, size = excluded.size,
             mtime_ns = excluded.mtime_ns, chunk_count = excluded.chunk_count,
             indexed_at = excluded.indexed_at";

    c.prepare_cached(UPSERT)?.execute(params![
        project,
        file.path,
        file.lang.as_str(),
        file.origin.as_str(),
        file.content_hash.as_str(),
        file.size as i64,
        file.mtime_ns,
        file.chunk_count,
        file.indexed_at,
    ])?;
    Ok(())
}

fn read_lang_mix(c: &Connection, project: &str) -> SqlResult<Vec<(Lang, u64)>> {
    const SELECT: &str = "SELECT lang, sum(chunk_count) AS chunks
         FROM files WHERE project_id = ?1
         GROUP BY lang ORDER BY chunks DESC, lang";

    let mut select = c.prepare(SELECT)?;
    let mut rows = select.query([project])?;
    let mut mix = Vec::new();
    while let Some(row) = rows.next()? {
        let chunks: i64 = row.get("chunks")?;
        if let Some(lang) = Lang::parse(&row.get::<_, String>("lang")?) {
            mix.push((lang, chunks.max(0) as u64));
        }
    }
    Ok(mix)
}

/// `bucket` is the name of the bucket the row was read out of, not a column:
/// a project's bucket is where it lives, and a column could disagree with it.
fn read_project(row: &Row<'_>, bucket: &str) -> SqlResult<Project> {
    let spec: String = row.get("spec_json")?;
    Ok(Project {
        id: ProjectId::new(row.get::<_, String>("id")?)?,
        name: row.get("name")?,
        bucket: bucket.to_string(),
        model: None,
        spec: serde_json::from_str::<ProjectSpec>(&spec).map_err(Error::from)?,
        host_root: row.get("host_root")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

fn read_file(row: &Row<'_>) -> SqlResult<FileRecord> {
    let lang: String = row.get("lang")?;
    let origin: String = row.get("origin")?;
    let size: i64 = row.get("size")?;
    Ok(FileRecord {
        path: row.get("path")?,
        lang: Lang::parse(&lang).unwrap_or(Lang::Other),
        origin: Origin::parse(&origin).unwrap_or(Origin::File),
        content_hash: ContentHash::from_hex(row.get::<_, String>("content_hash")?),
        size: size.max(0) as u64,
        mtime_ns: row.get("mtime_ns")?,
        chunk_count: row.get("chunk_count")?,
        indexed_at: row.get("indexed_at")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project;

    fn file(path: &str, hash: &str) -> FileRecord {
        FileRecord {
            path: path.into(),
            lang: Lang::Rust,
            origin: Origin::File,
            content_hash: ContentHash::from_hex(hash),
            size: 10,
            mtime_ns: 42,
            chunk_count: 2,
            indexed_at: 7,
        }
    }

    #[tokio::test]
    async fn projects_round_trip_and_upsert() {
        let cat = Bucket::open_in_memory().expect("bucket");
        cat.put_project(&project("demo")).await.expect("insert");
        let mut p = project("demo");
        p.name = "renamed".into();
        cat.put_project(&p).await.expect("update");

        let got = cat
            .require_project(&ProjectId::new("demo").expect("id"))
            .await
            .expect("get");
        assert_eq!(got.name, "renamed");
        assert_eq!(got.spec.root, "/workspaces/demo");
        assert_eq!(cat.list_projects().await.expect("list").len(), 1);
    }

    /// The bucket a project belongs to is read off the file it came from, so a
    /// row cannot claim one bucket while living in another.
    #[tokio::test]
    async fn a_project_reports_the_bucket_it_was_read_out_of() {
        let cat = Bucket::open_in_memory().expect("bucket");
        cat.put_project(&project("demo")).await.expect("insert");
        let got = cat
            .require_project(&ProjectId::new("demo").expect("id"))
            .await
            .expect("get");
        assert_eq!(got.bucket, cat.name());
    }

    #[tokio::test]
    async fn a_missing_project_is_not_found_not_a_crash() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let err = cat
            .require_project(&ProjectId::new("ghost").expect("id"))
            .await
            .expect_err("must fail");
        assert_eq!(err.code(), "not_found");
    }

    #[tokio::test]
    async fn files_are_keyed_by_path_and_overwritten_in_place() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let id = ProjectId::new("demo").expect("id");
        cat.put_project(&project("demo")).await.expect("insert");
        cat.put_file(&id, &file("src/a.rs", "h1"))
            .await
            .expect("put");
        cat.put_file(&id, &file("src/a.rs", "h2"))
            .await
            .expect("put again");

        let map = cat.file_map(&id).await.expect("map");
        assert_eq!(map.len(), 1);
        assert_eq!(map["src/a.rs"].content_hash.as_str(), "h2");

        assert!(
            cat.delete_file_record(&id, "src/a.rs")
                .await
                .expect("delete")
        );
        assert!(cat.file_map(&id).await.expect("map").is_empty());
    }

    #[tokio::test]
    async fn the_language_mix_puts_the_most_chunks_first() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let id = ProjectId::new("demo").expect("id");
        cat.put_project(&project("demo")).await.expect("insert");
        let doc = FileRecord {
            lang: Lang::Markdown,
            chunk_count: 9,
            ..file("README.md", "h0")
        };
        for record in [file("src/a.rs", "h1"), file("src/b.rs", "h2"), doc] {
            cat.put_file(&id, &record).await.expect("put");
        }
        let mix = cat.lang_mix(&id).await.expect("mix");
        assert_eq!(mix, [(Lang::Markdown, 9), (Lang::Rust, 4)]);
        let empty = cat.lang_mix(&ProjectId::new("ghost").expect("id")).await;
        assert!(empty.expect("no files is no mix").is_empty());
    }

    #[tokio::test]
    async fn deleting_a_project_takes_its_files_with_it() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let id = ProjectId::new("demo").expect("id");
        cat.put_project(&project("demo")).await.expect("insert");
        cat.put_file(&id, &file("src/a.rs", "h1"))
            .await
            .expect("put");
        assert!(cat.delete_project(&id).await.expect("delete"));
        assert!(cat.file_map(&id).await.expect("map").is_empty());
        assert!(!cat.delete_project(&id).await.expect("delete again"));
    }

    /// The bug this locks: a project absent from the member of its model — one
    /// never synced under it — made the count fail, and the request a 500.
    #[tokio::test]
    async fn counting_an_unknown_project_is_zero_not_a_failure() {
        let cat = Bucket::open_in_memory().expect("bucket");
        let ghost = ProjectId::new("ghost").expect("id");
        assert_eq!(cat.counts(&ghost).await.expect("counts"), (0, 0, None));
    }
}
