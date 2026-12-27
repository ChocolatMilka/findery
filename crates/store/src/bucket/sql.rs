//! What the queries of the bucket share: how they fail, how they count, and how
//! they read a single row.

use rusqlite::{Connection, Params, Row, Statement};

use findery_core::Error;

/// What a closure run against the connection returns.
pub(crate) type SqlResult<T> = Result<T, SqlError>;

/// Why a query failed: SQLite refused it, or a row it read makes no sense.
///
/// INTENT: `findery_core` knows nothing of SQLite, so `?` cannot turn a
/// `rusqlite::Error` into its [`Error`]. This type does the conversion once,
/// here, rather than on every line of every query.
#[derive(Debug)]
pub(crate) struct SqlError(Error);

impl From<rusqlite::Error> for SqlError {
    fn from(e: rusqlite::Error) -> Self {
        Self(Error::Store(e.to_string()))
    }
}

impl From<Error> for SqlError {
    fn from(e: Error) -> Self {
        Self(e)
    }
}

impl From<SqlError> for Error {
    fn from(e: SqlError) -> Self {
        e.0
    }
}

/// The one number a `count(*)` or a `sum(...)` answers.
pub(super) fn count(c: &Connection, query: &str, params: impl Params) -> SqlResult<u64> {
    let n: i64 = c.query_row(query, params, |row| row.get(0))?;
    Ok(n.max(0) as u64)
}

/// The first row a query answers, `None` when it answers nothing.
///
/// INTENT: rows named by a list of keys are read one by one through this rather
/// than by an `IN (...)` of every key. SQLite runs in this process, so a query
/// costs no round trip: 50 chunks take 0.4 ms instead of 0.1.
pub(super) fn first<T>(
    stmt: &mut Statement<'_>,
    params: impl Params,
    read: impl FnMut(&Row<'_>) -> SqlResult<T>,
) -> SqlResult<Option<T>> {
    stmt.query_and_then(params, read)?.next().transpose()
}
