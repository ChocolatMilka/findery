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
const MIGRATIONS: [&str; 1] = [include_str!("v1.sql")];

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
