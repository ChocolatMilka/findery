//! Bucket schema and forward-only migrations.
//!
//! INTENT: the bucket is the durable truth about what is indexed. The vector
//! backend is swappable and rebuildable; this file is not. Migrations are
//! append-only and numbered, and `user_version` is the single source of truth
//! for where a database stands.

use rusqlite::{Connection, Transaction, TransactionBehavior};

use findery_core::Error;

use super::sql::SqlResult;

/// One file per version, each taking a database from the version before it. To
/// change the schema, append one.
const MIGRATIONS: [&str; 2] = [include_str!("v1.sql"), include_str!("v2.sql")];

/// Schema version this binary writes.
pub const SCHEMA_VERSION: i64 = MIGRATIONS.len() as i64;

/// Opens the connection's pragmas and migrates it up to [`SCHEMA_VERSION`].
pub(crate) fn migrate(conn: &Connection) -> SqlResult<()> {
    // WAL keeps readers from blocking the sync writer; NORMAL is the right
    // durability point for an index that can always be rebuilt from source.
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;

    let version = user_version(conn)?;
    if version > SCHEMA_VERSION {
        return Err(Error::Store(format!(
            "bucket schema is version {version}, this binary understands {SCHEMA_VERSION}; \
             upgrade findery or point FINDERY_DATA_DIR elsewhere"
        ))
        .into());
    }
    if version < SCHEMA_VERSION {
        upgrade(conn)?;
    }
    Ok(())
}

/// Runs the missing migrations in one transaction: a file is at one version or
/// at the next, whenever the process dies.
fn upgrade(conn: &Connection) -> SqlResult<()> {
    let tx = Transaction::new_unchecked(conn, TransactionBehavior::Immediate)?;
    // Read again under the write lock: another process may just have migrated.
    let version = user_version(&tx)?;
    for migration in MIGRATIONS.iter().skip(version as usize) {
        tx.execute_batch(migration)?;
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

fn user_version(conn: &Connection) -> SqlResult<i64> {
    Ok(conn.query_row("PRAGMA user_version", [], |row| row.get(0))?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrating_twice_is_a_no_op() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        migrate(&conn).expect("first migration");
        migrate(&conn).expect("second migration");
        let v: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .expect("version");
        assert_eq!(v, SCHEMA_VERSION);
    }

    #[test]
    fn a_future_schema_is_refused_rather_than_corrupted() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
            .expect("bump");
        let err = Error::from(migrate(&conn).expect_err("must refuse"));
        assert_eq!(err.code(), "store");
    }

    /// A version 1 file with two chunks and their vectors, only the first of
    /// which is in the cache.
    fn version_1_file(recipe: Option<&str>) -> Connection {
        let conn = Connection::open_in_memory().expect("in-memory db");
        conn.execute_batch(MIGRATIONS[0]).expect("version 1");
        conn.pragma_update(None, "user_version", 1).expect("stamp");
        conn.execute_batch(
            "INSERT INTO chunks VALUES
                 ('c1', 'p', 'a.rs', 'rust', 0, 'function', 'f', NULL, 1, 2, 'h1', 'fn f'),
                 ('c2', 'p', 'b.rs', 'rust', 0, 'function', 'g', NULL, 1, 2, 'h2', 'fn g');
             INSERT INTO embeddings VALUES ('mock:1', 'h1', 1, x'0000803f', 7);
             INSERT INTO vectors VALUES
                 ('p', 'c1', 1, x'0000803f', 'a.rs', 'rust', 'function', 'f'),
                 ('p', 'c2', 1, x'00000040', 'b.rs', 'rust', 'function', 'g');",
        )
        .expect("rows");
        if let Some(recipe) = recipe {
            conn.execute("INSERT INTO meta VALUES ('embedding_recipe', ?1)", [recipe])
                .expect("recipe");
        }
        conn
    }

    fn live_vectors(conn: &Connection) -> Vec<(String, String, Vec<u8>)> {
        let mut select = conn
            .prepare("SELECT chunk_id, path, vec FROM live_vectors ORDER BY chunk_id")
            .expect("prepare");
        let rows = select.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)));
        rows.expect("query").map(|row| row.expect("row")).collect()
    }

    #[test]
    fn a_version_1_file_keeps_every_vector_even_one_the_cache_lacks() {
        let conn = version_1_file(Some("mock:1"));
        migrate(&conn).expect("migration");
        assert_eq!(
            live_vectors(&conn),
            [
                ("c1".into(), "a.rs".into(), 1.0f32.to_le_bytes().to_vec()),
                ("c2".into(), "b.rs".into(), 2.0f32.to_le_bytes().to_vec()),
            ]
        );
    }

    #[test]
    fn a_version_1_file_without_a_recipe_keeps_its_chunks_and_no_vector() {
        let conn = version_1_file(None);
        migrate(&conn).expect("migration");
        let rows = |table: &str| -> i64 {
            conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0))
                .expect("count")
        };
        assert_eq!(rows("chunks"), 2);
        assert_eq!(rows("vectors"), 0);
    }

    /// A migration that fails half-way must leave the file as it was, still
    /// readable by the version that wrote it.
    #[test]
    fn a_migration_that_fails_changes_nothing() {
        let conn = version_1_file(Some("mock:1"));
        conn.execute_batch("CREATE TABLE vectors_v1 (x)")
            .expect("a table in the way");
        migrate(&conn).expect_err("the rename is refused");
        assert_eq!(user_version(&conn).expect("version"), 1);
        let kept: i64 = conn
            .query_row("SELECT count(vec) FROM vectors", [], |r| r.get(0))
            .expect("the old table");
        assert_eq!(kept, 2);
    }

    #[test]
    fn full_text_search_is_available() {
        let conn = Connection::open_in_memory().expect("in-memory db");
        migrate(&conn).expect("migration");
        conn.execute(
            "INSERT INTO chunks_fts (id, project_id, text, symbol, path) VALUES (?, ?, ?, ?, ?)",
            rusqlite::params!["c1", "p", "fn retry_with_backoff()", "retry", "src/net.rs"],
        )
        .expect("insert");
        let n: i64 = conn
            .query_row(
                "SELECT count(*) FROM chunks_fts WHERE chunks_fts MATCH 'retry'",
                [],
                |r| r.get(0),
            )
            .expect("match");
        assert_eq!(n, 1);
    }
}
