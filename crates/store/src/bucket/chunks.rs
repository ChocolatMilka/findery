//! Chunk rows and the full-text index that shadows them.
//!
//! INTENT: `chunks` and `chunks_fts` are written in the same transaction, on
//! purpose. A keyword index that lags the chunk table returns hits pointing at
//! text that no longer exists, which is worse than no keyword leg at all.

use std::collections::HashSet;

use rusqlite::{Connection, Row, params};

use findery_core::Result;
use findery_core::ids::{ChunkId, ContentHash, ProjectId};
use findery_core::model::{Chunk, ChunkKind, Lang, ScoredChunk};

use super::sql::{SqlResult, first};
use super::{Bucket, blob_to_vec};

/// Every column [`read_chunk`] needs.
const CHUNK_SELECT: &str = "SELECT id, project_id, path, lang, ordinal, kind, symbol, breadcrumb,
                                   start_line, end_line, content_hash, text
                            FROM chunks";

impl Bucket {
    /// Replaces every chunk of one file, returning the ids that disappeared.
    ///
    /// The caller uses that list to evict the matching vectors: the bucket
    /// never reaches into the vector store itself.
    pub async fn replace_file_chunks(
        &self,
        project: &ProjectId,
        path: &str,
        chunks: Vec<Chunk>,
    ) -> Result<Vec<ChunkId>> {
        let (project, path) = (project.to_string(), path.to_string());
        self.with_conn(move |c| replace_chunks(c, &project, &path, &chunks))
            .await
    }

    /// Removes every chunk of one file, returning their ids.
    pub async fn delete_file_chunks(
        &self,
        project: &ProjectId,
        path: &str,
    ) -> Result<Vec<ChunkId>> {
        self.replace_file_chunks(project, path, Vec::new()).await
    }

    /// Loads chunks by id, in the order requested; unknown ids are skipped.
    pub async fn get_chunks(&self, project: &ProjectId, ids: &[ChunkId]) -> Result<Vec<Chunk>> {
        let (project, ids) = (project.to_string(), ids.to_vec());
        self.with_conn(move |c| chunks_by_id(c, &project, &ids))
            .await
    }

    /// The chunks of one file, in file order — what resolves a `path:L…`
    /// locator to the chunk it names.
    pub async fn chunks_of_file(&self, project: &ProjectId, path: &str) -> Result<Vec<Chunk>> {
        let (project, path) = (project.to_string(), path.to_string());
        let query = format!("{CHUNK_SELECT} WHERE project_id = ?1 AND path = ?2 ORDER BY ordinal");
        self.with_conn(move |c| {
            c.prepare(&query)?
                .query_and_then([&project, &path], read_chunk)?
                .collect()
        })
        .await
    }

    /// Every chunk of a project, by path then by position, for the exporter.
    pub async fn all_chunks(&self, project: &ProjectId) -> Result<Vec<Chunk>> {
        let project = project.to_string();
        let query = format!("{CHUNK_SELECT} WHERE project_id = ?1 ORDER BY path, ordinal");
        self.with_conn(move |c| {
            c.prepare(&query)?
                .query_and_then([&project], read_chunk)?
                .collect()
        })
        .await
    }

    /// Hands every chunk of a project to `visit` with its cached vector under
    /// `recipe`, in file order, and returns the state it built. A chunk the
    /// cache knows nothing of comes with `None`.
    pub async fn fold_embedded_chunks<T, F>(
        &self,
        project: &ProjectId,
        recipe: &str,
        state: T,
        visit: F,
    ) -> Result<T>
    where
        T: Send + 'static,
        F: FnMut(&mut T, Chunk, Option<Vec<f32>>) -> Result<()> + Send + 'static,
    {
        let (project, recipe) = (project.to_string(), recipe.to_string());
        self.with_conn(move |c| fold_embedded(c, &project, &recipe, state, visit))
            .await
    }

    /// BM25 keyword search over the chunk text, symbols and paths.
    pub async fn keyword_search(
        &self,
        project: &ProjectId,
        query: &str,
        limit: usize,
    ) -> Result<Vec<ScoredChunk>> {
        let Some(words) = fts_query(query) else {
            return Ok(Vec::new());
        };
        let project = project.to_string();
        self.with_conn(move |c| match_words(c, &project, &words, limit))
            .await
    }
}

fn replace_chunks(
    c: &Connection,
    project: &str,
    path: &str,
    chunks: &[Chunk],
) -> SqlResult<Vec<ChunkId>> {
    let tx = c.unchecked_transaction()?;
    let mut gone = take_file_chunks(&tx, project, path)?;
    for chunk in chunks {
        insert_chunk(&tx, project, chunk)?;
    }
    tx.commit()?;

    let kept: HashSet<&ChunkId> = chunks.iter().map(|chunk| &chunk.id).collect();
    gone.retain(|id| !kept.contains(id));
    Ok(gone)
}

fn chunks_by_id(c: &Connection, project: &str, ids: &[ChunkId]) -> SqlResult<Vec<Chunk>> {
    let mut select = c.prepare(&format!("{CHUNK_SELECT} WHERE id = ?1 AND project_id = ?2"))?;
    let mut found = Vec::with_capacity(ids.len());
    for id in ids {
        found.extend(first(&mut select, [id.as_str(), project], read_chunk)?);
    }
    Ok(found)
}

/// Runs an FTS5 expression over a project, best match first.
///
/// Scores are returned positive and descending: `bm25()` is negative and
/// ascending, which would silently invert any fusion built on top.
fn match_words(
    c: &Connection,
    project: &str,
    words: &str,
    limit: usize,
) -> SqlResult<Vec<ScoredChunk>> {
    const SELECT: &str = "SELECT id, bm25(chunks_fts, 1.0, 4.0, 2.0) AS rank
         FROM chunks_fts
         WHERE chunks_fts MATCH ?1 AND project_id = ?2
         ORDER BY rank
         LIMIT ?3";

    let read_hit = |row: &Row<'_>| {
        Ok(ScoredChunk {
            id: read_id(row)?,
            score: -row.get::<_, f64>("rank")? as f32,
        })
    };
    c.prepare(SELECT)?
        .query_and_then(params![words, project, limit as i64], read_hit)?
        .collect()
}

/// Deletes the chunks of one file with their full-text rows, returning their
/// ids.
fn take_file_chunks(c: &Connection, project: &str, path: &str) -> SqlResult<Vec<ChunkId>> {
    const DELETE: &str = "DELETE FROM chunks WHERE project_id = ?1 AND path = ?2 RETURNING id";

    let taken = c
        .prepare(DELETE)?
        .query_and_then([project, path], read_id)?
        .collect::<SqlResult<Vec<_>>>()?;
    if !taken.is_empty() {
        delete_fts_rows(c, project, path)?;
    }
    Ok(taken)
}

/// Deletes the full-text rows of one file.
///
/// INTENT: `chunks_fts` is only indexed by words, so finding a file by equality
/// alone reads every row: 44 ms at 50k chunks. Matching the words of its path
/// first leaves a few rows to compare: 3 ms.
fn delete_fts_rows(c: &Connection, project: &str, path: &str) -> SqlResult<()> {
    const DELETE: &str = "DELETE FROM chunks_fts WHERE project_id = ?1 AND path = ?2";
    const DELETE_MATCHING: &str =
        "DELETE FROM chunks_fts WHERE project_id = ?1 AND path = ?2 AND chunks_fts MATCH ?3";

    match path_words(path) {
        Some(words) => c.execute(DELETE_MATCHING, [project, path, &words])?,
        None => c.execute(DELETE, [project, path])?,
    };
    Ok(())
}

/// The FTS5 expression matching the words of a path, `None` when it has none.
fn path_words(path: &str) -> Option<String> {
    if !path.contains(|c: char| c.is_ascii_alphanumeric()) {
        return None;
    }
    let quoted = path.replace('"', "\"\"");
    Some(format!("path : \"{quoted}\""))
}

/// Writes one chunk and the full-text row that shadows it.
fn insert_chunk(c: &Connection, project: &str, chunk: &Chunk) -> SqlResult<()> {
    const UPSERT: &str = "INSERT INTO chunks
             (id, project_id, path, lang, ordinal, kind, symbol, breadcrumb,
              start_line, end_line, content_hash, text)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
         ON CONFLICT(id) DO UPDATE SET
             path = excluded.path, lang = excluded.lang, ordinal = excluded.ordinal,
             kind = excluded.kind, symbol = excluded.symbol, breadcrumb = excluded.breadcrumb,
             start_line = excluded.start_line, end_line = excluded.end_line,
             content_hash = excluded.content_hash, text = excluded.text";
    const INSERT_FTS: &str = "INSERT INTO chunks_fts (id, project_id, text, symbol, path)
         VALUES (?1, ?2, ?3, ?4, ?5)";

    c.prepare_cached(UPSERT)?.execute(params![
        chunk.id.as_str(),
        project,
        chunk.path,
        chunk.lang.as_str(),
        chunk.ordinal,
        chunk.kind.as_str(),
        chunk.symbol,
        chunk.breadcrumb,
        chunk.start_line,
        chunk.end_line,
        chunk.content_hash.as_str(),
        chunk.text,
    ])?;

    let symbol = chunk.breadcrumb.as_deref().or(chunk.symbol.as_deref());
    c.prepare_cached(INSERT_FTS)?.execute(params![
        chunk.id.as_str(),
        project,
        chunk.text,
        symbol.unwrap_or_default(),
        chunk.path,
    ])?;
    Ok(())
}

fn read_id(row: &Row<'_>) -> SqlResult<ChunkId> {
    Ok(ChunkId::from_hex(row.get::<_, String>("id")?))
}

fn fold_embedded<T>(
    c: &Connection,
    project: &str,
    recipe: &str,
    mut state: T,
    mut visit: impl FnMut(&mut T, Chunk, Option<Vec<f32>>) -> Result<()>,
) -> SqlResult<T> {
    const SELECT: &str = "SELECT c.*, e.vec AS vec
         FROM chunks c
         LEFT JOIN embeddings e ON e.recipe = ?2 AND e.content_hash = c.content_hash
         WHERE c.project_id = ?1
         ORDER BY c.path, c.ordinal";

    let mut select = c.prepare(SELECT)?;
    let mut rows = select.query([project, recipe])?;
    while let Some(row) = rows.next()? {
        let vector = row.get_ref("vec")?.as_blob_or_null();
        let vector = vector.map_err(rusqlite::Error::from)?;
        visit(
            &mut state,
            read_chunk(row)?,
            vector.map(blob_to_vec).transpose()?,
        )?;
    }
    Ok(state)
}

fn read_chunk(row: &Row<'_>) -> SqlResult<Chunk> {
    let lang: String = row.get("lang")?;
    let kind: String = row.get("kind")?;
    Ok(Chunk {
        id: read_id(row)?,
        project: ProjectId::new(row.get::<_, String>("project_id")?)?,
        path: row.get("path")?,
        lang: Lang::parse(&lang).unwrap_or(Lang::Other),
        ordinal: row.get("ordinal")?,
        kind: ChunkKind::parse(&kind).unwrap_or(ChunkKind::Text),
        symbol: row.get("symbol")?,
        breadcrumb: row.get("breadcrumb")?,
        start_line: row.get("start_line")?,
        end_line: row.get("end_line")?,
        content_hash: ContentHash::from_hex(row.get::<_, String>("content_hash")?),
        text: row.get("text")?,
    })
}

/// Turns free-form text into a safe FTS5 MATCH expression.
///
/// INTENT: user text reaches this straight from an MCP tool call. Passing it
/// raw to FTS5 turns `foo:bar` or a stray `"` into a syntax error at best. We
/// keep identifier-ish tokens, quote each one, and OR them for recall — the
/// fusion step upstream is what turns recall back into precision.
fn fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|t| t.len() >= 2)
        .take(24)
        .map(|t| format!("\"{}\"", t.to_lowercase()))
        .collect();
    if tokens.is_empty() {
        return None;
    }
    Some(tokens.join(" OR "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::project;

    fn chunk(id_seed: u32, path: &str, text: &str) -> Chunk {
        let project = ProjectId::new("demo").expect("id");
        Chunk {
            id: ChunkId::derive(&project, path, id_seed),
            project,
            path: path.into(),
            lang: Lang::Rust,
            ordinal: id_seed,
            kind: ChunkKind::Function,
            symbol: Some("retry_with_backoff".into()),
            breadcrumb: Some("Net > retry_with_backoff".into()),
            start_line: 1,
            end_line: 9,
            content_hash: ContentHash::of(text.as_bytes()),
            text: text.into(),
        }
    }

    async fn bucket() -> (Bucket, ProjectId) {
        let cat = Bucket::open_in_memory().expect("bucket");
        let demo = project("demo");
        cat.put_project(&demo).await.expect("project");
        (cat, demo.id)
    }

    #[tokio::test]
    async fn the_chunks_of_one_file_come_back_in_file_order_and_others_stay_out() {
        let (cat, id) = bucket().await;
        let (a, b) = (
            chunk(0, "src/a.rs", "fn a() {}"),
            chunk(1, "src/a.rs", "fn b() {}"),
        );
        cat.replace_file_chunks(&id, "src/a.rs", vec![b.clone(), a.clone()])
            .await
            .expect("a.rs");
        cat.replace_file_chunks(&id, "src/z.rs", vec![chunk(0, "src/z.rs", "fn z() {}")])
            .await
            .expect("z.rs");
        let got = cat.chunks_of_file(&id, "src/a.rs").await.expect("read");
        assert_eq!(got.iter().map(|c| c.ordinal).collect::<Vec<_>>(), [0, 1]);
        assert!(
            cat.chunks_of_file(&id, "nope.rs")
                .await
                .expect("read")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn replacing_chunks_reports_exactly_what_disappeared() {
        let (cat, id) = bucket().await;
        let a = chunk(0, "src/net.rs", "fn one() {}");
        let b = chunk(1, "src/net.rs", "fn two() {}");
        let removed = cat
            .replace_file_chunks(&id, "src/net.rs", vec![a.clone(), b.clone()])
            .await
            .expect("v1");
        assert!(removed.is_empty());

        // Second pass keeps ordinal 0 and drops ordinal 1.
        let removed = cat
            .replace_file_chunks(&id, "src/net.rs", vec![a.clone()])
            .await
            .expect("v2");
        assert_eq!(removed, vec![b.id.clone()]);
        assert_eq!(cat.all_chunks(&id).await.expect("all").len(), 1);
    }

    #[tokio::test]
    async fn chunks_come_back_in_the_order_requested() {
        let (cat, id) = bucket().await;
        let a = chunk(0, "src/a.rs", "fn one() {}");
        let b = chunk(1, "src/a.rs", "fn two() {}");
        cat.replace_file_chunks(&id, "src/a.rs", vec![a.clone(), b.clone()])
            .await
            .expect("write");

        let got = cat
            .get_chunks(
                &id,
                &[b.id.clone(), a.id.clone(), ChunkId::from_hex("deadbeef")],
            )
            .await
            .expect("read");
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].id, b.id);
        assert_eq!(got[1].id, a.id);
    }

    #[tokio::test]
    async fn keyword_search_finds_symbols_and_survives_hostile_input() {
        let (cat, id) = bucket().await;
        let c = chunk(0, "src/net.rs", "fn retry_with_backoff(attempts: u32) {}");
        cat.replace_file_chunks(&id, "src/net.rs", vec![c.clone()])
            .await
            .expect("write");

        let hits = cat
            .keyword_search(&id, "backoff retry", 10)
            .await
            .expect("search");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].id, c.id);
        assert!(
            hits[0].score > 0.0,
            "scores must be positive and descending"
        );

        // Raw FTS5 syntax must not blow up the query.
        let hits = cat
            .keyword_search(&id, "NEAR( \"unclosed AND *", 10)
            .await
            .expect("search");
        assert!(hits.len() <= 1);
        assert!(
            cat.keyword_search(&id, "%%%", 10)
                .await
                .expect("search")
                .is_empty()
        );
    }

    /// The full-text rows are found through the path: whatever it is spelled
    /// like, all of them go, and only them.
    #[tokio::test]
    async fn deleting_a_file_clears_its_keyword_rows_whatever_its_path() {
        let (cat, id) = bucket().await;
        let paths = ["a.rs", "src/a.rs", "say \"hi\" (1).md", "déjà/été.rs", "--"];
        for path in paths {
            cat.replace_file_chunks(&id, path, vec![chunk(0, path, "fn shared() {}")])
                .await
                .expect("write");
        }
        for (deleted, path) in paths.iter().enumerate() {
            cat.delete_file_chunks(&id, path).await.expect("delete");
            let left = cat.keyword_search(&id, "shared", 10).await.expect("search");
            assert_eq!(left.len(), paths.len() - deleted - 1, "after `{path}`");
        }
    }

    #[tokio::test]
    async fn deleted_chunks_leave_no_ghost_in_the_keyword_index() {
        let (cat, id) = bucket().await;
        let c = chunk(0, "src/net.rs", "fn retry_with_backoff() {}");
        cat.replace_file_chunks(&id, "src/net.rs", vec![c])
            .await
            .expect("write");
        cat.delete_file_chunks(&id, "src/net.rs")
            .await
            .expect("delete");
        assert!(
            cat.keyword_search(&id, "backoff", 10)
                .await
                .expect("search")
                .is_empty()
        );
    }

    #[test]
    fn fts_query_keeps_only_usable_tokens() {
        assert_eq!(
            fts_query("retry_with_backoff"),
            Some("\"retry_with_backoff\"".into())
        );
        assert_eq!(fts_query("a ? !"), None);
        assert_eq!(fts_query("Foo::bar"), Some("\"foo\" OR \"bar\"".into()));
    }
}
