//! The PostgreSQL connection pool and the schema migrations.

use std::time::Duration;

use sqlx::{
    PgConnection, PgPool, Row,
    migrate::Migrator,
    postgres::{PgPoolOptions, PgRow},
};

/// The schema migrations in `crates/server/migrations/`, embedded in the
/// binary and applied at startup. Tests use it through `#[sqlx::test]`.
pub static MIGRATOR: Migrator = sqlx::migrate!();

pub async fn connect(database_url: &str) -> Result<PgPool, sqlx::Error> {
    options().connect(database_url).await
}

/// The server's pool settings.
///
/// A connection that comes back still inside a transaction block is closed,
/// never reused: a plain write on it would join that transaction and be lost
/// with it (#209). sqlx 0.9 leaves one behind when a `begin` is cancelled
/// after sending `BEGIN` and before its answer, as when a client goes away
/// and hyper drops the handler: there is nothing to roll back yet, so the
/// `BEGIN` goes out with the pool's next ping.
pub fn options() -> PgPoolOptions {
    PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(Duration::from_secs(5))
        .after_release(|conn, _| {
            Box::pin(async move {
                if in_transaction_block(conn).await? {
                    tracing::warn!("closing a database connection left inside a transaction");
                    return Ok(false);
                }
                Ok(true)
            })
        })
}

/// Whether `conn` is inside a transaction block, after anything queued on it
/// (such as a dropped transaction's rollback) has run. Outside one, each
/// simple-protocol statement is a transaction of its own and starts it, so
/// the two timestamps are the same; inside one, the transaction started with
/// an earlier statement. sqlx tracks only the transactions it saw begin.
pub async fn in_transaction_block(conn: &mut PgConnection) -> sqlx::Result<bool> {
    let row: PgRow = sqlx::raw_sql("SELECT transaction_timestamp() <> statement_timestamp()")
        .fetch_one(conn)
        .await?;
    row.try_get(0)
}

/// `value` with `ILIKE`'s wildcards and escape character escaped, so it
/// matches only itself.
pub(crate) fn escape_like(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn like_wildcards_are_escaped() {
        assert_eq!(escape_like("100%_\\x"), "100\\%\\_\\\\x");
        assert_eq!(escape_like("宇多田"), "宇多田");
    }
}
