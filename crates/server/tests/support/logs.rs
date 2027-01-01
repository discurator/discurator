//! What the server logs during a test.

use std::{
    io::Write,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
};

use tracing_subscriber::{
    Layer, filter::DynFilterFn, layer::SubscriberExt, util::SubscriberInitExt,
};

/// A writer the test's log lines go to.
#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// How many [`Capturing`]s are alive: the global subscriber records only
/// while one is.
static CAPTURING: AtomicUsize = AtomicUsize::new(0);

/// Every log line the test binary writes while this is alive, at every
/// level: a global subscriber, since a thread's own misses what callsites
/// other tests' threads registered first. Every file's tests are one binary
/// (#570), so under `cargo test` the subscriber outlives this test; it
/// records only while a `Capturing` is alive, and the other tests' events
/// skip it the rest of the time. What other tests logged while one was alive
/// is in it too, so look for something only your test logs, such as an address
/// no other test uses (#1439).
pub struct Capturing(Captured);

impl Capturing {
    /// What has been logged so far.
    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.0.lock().unwrap()).into_owned()
    }
}

impl Drop for Capturing {
    fn drop(&mut self) {
        CAPTURING.fetch_sub(1, Ordering::SeqCst);
    }
}

pub fn captured_logs() -> Capturing {
    static LOGS: OnceLock<Captured> = OnceLock::new();
    let captured = LOGS
        .get_or_init(|| {
            let captured = Captured::default();
            let writer = captured.clone();
            tracing_subscriber::registry()
                .with(
                    tracing_subscriber::fmt::layer()
                        .with_ansi(false)
                        .with_writer(move || writer.clone())
                        .with_filter(DynFilterFn::new(|_, _| {
                            CAPTURING.load(Ordering::SeqCst) > 0
                        })),
                )
                .init();
            captured
        })
        .clone();
    CAPTURING.fetch_add(1, Ordering::SeqCst);
    Capturing(captured)
}
