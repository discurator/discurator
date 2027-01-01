//! The connection pool never hands out a connection that is still inside a
//! transaction, however the last user's future ended (#209).

use std::{
    future::Future,
    pin::pin,
    sync::Arc,
    task::{Context, Waker},
};

use discurator_server::db;
use sqlx::{
    Connection, PgConnection, PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{
        TcpListener, TcpStream,
        tcp::{OwnedReadHalf, OwnedWriteHalf},
    },
    sync::watch,
};

/// The server's pool, with one connection, so every user gets the same one.
async fn one_connection(connect: PgConnectOptions) -> PgPool {
    db::options()
        .max_connections(1)
        .connect_with(connect)
        .await
        .unwrap()
}

/// Polls `future` once and drops it, as hyper drops a handler whose client
/// went away. True when it was still pending.
///
/// A loaded machine's server can answer `BEGIN` within that one poll, every
/// time (#288, #317), so each test first makes sure the answer can't come
/// yet.
fn cancel_after_one_poll<F: Future>(future: F) -> bool {
    let mut future = pin!(future);
    let mut cx = Context::from_waker(Waker::noop());
    future.as_mut().poll(&mut cx).is_pending()
}

/// A TCP proxy in front of PostgreSQL that can hold what its clients send.
/// While it is closed, nothing a client sends reaches the server, so nothing
/// it sends is answered.
struct Gate {
    port: u16,
    open: watch::Sender<bool>,
    /// Bytes that arrived while the gate was closed.
    held: watch::Receiver<usize>,
}

impl Gate {
    async fn start(server: &PgConnectOptions) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = (server.get_host().to_owned(), server.get_port());
        let (open, opened) = watch::channel(true);
        let (held_tx, held) = watch::channel(0);
        let held_tx = Arc::new(held_tx);
        tokio::spawn(async move {
            loop {
                let (client, _) = listener.accept().await.unwrap();
                let upstream = TcpStream::connect(server.clone()).await.unwrap();
                let (from_client, mut to_client) = client.into_split();
                let (mut from_server, to_server) = upstream.into_split();
                tokio::spawn(hold_or_forward(
                    from_client,
                    to_server,
                    opened.clone(),
                    held_tx.clone(),
                ));
                tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
                });
            }
        });
        Self { port, open, held }
    }

    /// `server`'s options, through the gate.
    fn options(&self, server: &PgConnectOptions) -> PgConnectOptions {
        server.clone().host("127.0.0.1").port(self.port)
    }

    fn close(&self) {
        self.open.send_replace(false);
    }

    fn open(&self) {
        self.open.send_replace(true);
    }

    /// Waits until something sent while the gate was closed has arrived.
    async fn holding(&self) {
        self.held.clone().wait_for(|held| *held > 0).await.unwrap();
    }
}

/// Copies what a client sends to the server, holding each read that arrives
/// while the gate is closed until it opens.
async fn hold_or_forward(
    mut from: OwnedReadHalf,
    mut to: OwnedWriteHalf,
    mut open: watch::Receiver<bool>,
    held: Arc<watch::Sender<usize>>,
) {
    let mut buf = vec![0; 8192];
    loop {
        let n = match from.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        let closed = !*open.borrow_and_update();
        if closed {
            held.send_modify(|held| *held += n);
            if open.wait_for(|open| *open).await.is_err() {
                break;
            }
        }
        if to.write_all(&buf[..n]).await.is_err() {
            break;
        }
    }
    let _ = to.shutdown().await;
}

async fn in_transaction_block(conn: &mut PgConnection) -> bool {
    db::in_transaction_block(conn).await.unwrap()
}

/// Writes a row on the pool, outside any transaction, and reads it back on a
/// connection of its own: a write that landed in a stale transaction isn't
/// visible to anyone else.
async fn write_is_committed(pool: &PgPool, connect: &PgConnectOptions) -> bool {
    sqlx::query("INSERT INTO pool_check (note) VALUES ('after')")
        .execute(pool)
        .await
        .unwrap();
    let mut other = PgConnection::connect_with(connect).await.unwrap();
    let seen: i64 = sqlx::query_scalar("SELECT count(*) FROM pool_check WHERE note = 'after'")
        .fetch_one(&mut other)
        .await
        .unwrap();
    seen == 1
}

async fn make_table(pool: &PgPool) {
    sqlx::query("CREATE TABLE pool_check (note text NOT NULL)")
        .execute(pool)
        .await
        .unwrap();
}

/// `begin` cancelled after sending `BEGIN` but before its answer arrived:
/// sqlx 0.9 has nothing to roll back yet, so the connection would go back to
/// the pool inside the transaction.
///
/// A loaded machine's server can answer `BEGIN` within the one poll, every
/// time (#288), so the connection first sends a statement that waits for a
/// lock another connection holds, and drops it unanswered. `BEGIN` queues
/// behind it, and can't be answered until the lock is released, after the
/// poll.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cancelled_begin_leaves_no_transaction(_: PgPoolOptions, connect: PgConnectOptions) {
    let pool = one_connection(connect.clone()).await;
    make_table(&pool).await;

    let mut holder = PgConnection::connect_with(&connect).await.unwrap();
    sqlx::raw_sql("SELECT pg_advisory_lock(288)")
        .execute(&mut holder)
        .await
        .unwrap();
    let mut conn = pool.acquire().await.unwrap();
    // The simple protocol: one message, sent by the first poll.
    assert!(
        cancel_after_one_poll(
            sqlx::raw_sql("SELECT pg_advisory_xact_lock(288)").execute(&mut *conn)
        ),
        "the lock was taken while another connection held it"
    );
    assert!(
        cancel_after_one_poll(conn.begin()),
        "BEGIN was answered while the statement before it waited for the lock"
    );
    sqlx::raw_sql("SELECT pg_advisory_unlock(288)")
        .execute(&mut holder)
        .await
        .unwrap();
    drop(conn);

    let mut next = pool.acquire().await.unwrap();
    assert!(
        !in_transaction_block(&mut next).await,
        "the next user is in a transaction"
    );
    drop(next);
    assert!(
        write_is_committed(&pool, &connect).await,
        "a plain write was lost"
    );
}

/// The same through `PgPool::begin`, which handlers use.
///
/// `pool.begin()` acquires the connection itself, so nothing can be queued on
/// it ahead of `BEGIN`. Instead the pool connects through a [`Gate`], closed
/// for the poll, so `BEGIN` can't reach the server before the future is
/// dropped (#317).
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_cancelled_pool_begin_leaves_no_transaction(_: PgPoolOptions, connect: PgConnectOptions) {
    let gate = Gate::start(&connect).await;
    // Without the ping before acquiring, the first poll takes the idle
    // connection and sends BEGIN, so it is BEGIN's answer that never comes.
    let pool = db::options()
        .max_connections(1)
        .test_before_acquire(false)
        .connect_with(gate.options(&connect))
        .await
        .unwrap();
    make_table(&pool).await;
    while pool.num_idle() == 0 {
        tokio::task::yield_now().await;
    }

    gate.close();
    assert!(
        cancel_after_one_poll(pool.begin()),
        "BEGIN was answered while the gate held it"
    );
    // The poll sent BEGIN; once it has reached the gate, let it through.
    gate.holding().await;
    gate.open();

    let mut next = pool.acquire().await.unwrap();
    assert!(
        !in_transaction_block(&mut next).await,
        "the next user is in a transaction"
    );
    drop(next);
    assert!(
        write_is_committed(&pool, &connect).await,
        "a plain write was lost"
    );
}

/// A transaction dropped halfway through, between two statements and in the
/// middle of one, is rolled back before the connection is used again.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_dropped_transaction_is_rolled_back(_: PgPoolOptions, connect: PgConnectOptions) {
    let pool = one_connection(connect.clone()).await;
    make_table(&pool).await;

    let mut tx = pool.begin().await.unwrap();
    sqlx::query("INSERT INTO pool_check (note) VALUES ('rolled back')")
        .execute(&mut *tx)
        .await
        .unwrap();
    let sleep = sqlx::query("SELECT pg_sleep(0.2)").execute(&mut *tx);
    assert!(cancel_after_one_poll(sleep));
    drop(tx);

    let mut next = pool.acquire().await.unwrap();
    assert!(
        !in_transaction_block(&mut next).await,
        "the next user is in a transaction"
    );
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM pool_check")
        .fetch_one(&mut *next)
        .await
        .unwrap();
    assert_eq!(kept, 0, "the dropped transaction's write was kept");
    drop(next);
    assert!(
        write_is_committed(&pool, &connect).await,
        "a plain write was lost"
    );
}

/// The check the pool relies on tells the two states apart.
#[sqlx::test(migrator = "discurator_server::db::MIGRATOR")]
async fn a_transaction_block_is_detected(pool: PgPool) {
    let mut conn = pool.acquire().await.unwrap();
    assert!(!in_transaction_block(&mut conn).await);
    let mut tx = conn.begin().await.unwrap();
    assert!(in_transaction_block(&mut tx).await);
    tx.rollback().await.unwrap();
    assert!(!in_transaction_block(&mut conn).await);
}
