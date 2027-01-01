//! Watching rate limiters on tokio's paused clock, held still.
//!
//! On the real clock a busy machine moves requests away from the turns a
//! limiter gave them: a task woken late and the next woken on time arrive
//! closer together than their turns. A paused clock that is left to itself
//! is no better: it jumps to the next timer whenever every task is idle,
//! which a request in flight on loopback can look like. So these keep the
//! clock still while requests are in flight ([`until`] yields rather than
//! waiting), and only the test moves it ([`advance_past`]). A request then
//! reaches a fake at the instant of its turn, however busy the machine.
//!
//! A turn that has come starts at once. One still to come is a timer, and
//! tokio's timers fire on whole milliseconds of its own, which the paused
//! clock needn't be on (it isn't after `tokio::time::pause` mid-test), so
//! it can start up to a millisecond late ([`advance_past`],
//! [`assert_turns`]).

use std::time::Duration;

use tokio::time::Instant;

/// How late a timer can fire on the paused clock.
const TICK: Duration = Duration::from_millis(1);

/// Wait until `done` holds, keeping the paused clock still. Fails after ten
/// seconds of real time.
pub async fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(
            std::time::Instant::now() < deadline,
            "still waiting for {what}"
        );
        tokio::task::yield_now().await;
    }
}

/// Let `real` time pass, keeping the paused clock still: long enough for a
/// request that is due to reach a fake, so a test can tell that one that
/// isn't due hasn't. It can't make a correct client fail, only let a broken
/// one pass on a machine slower than `real`.
pub async fn settle(real: Duration) {
    let end = std::time::Instant::now() + real;
    until("time to pass", || std::time::Instant::now() >= end).await;
}

/// Move the paused clock to just past `instant`, so that a timer due then
/// has fired, and one due a millisecond or more later hasn't.
pub async fn advance_past(instant: Instant) {
    let wait = instant.saturating_duration_since(Instant::now());
    tokio::time::advance(wait + TICK).await;
}

/// That each of `arrivals` came at its turn in `due`, and no more than a
/// tick after it.
#[track_caller]
pub fn assert_turns(arrivals: &[Instant], due: &[Instant]) {
    let on_time = arrivals.len() == due.len()
        && arrivals
            .iter()
            .zip(due)
            .all(|(arrival, due)| due <= arrival && *arrival <= *due + TICK);
    // In milliseconds from the first turn.
    let since = |instants: &[Instant]| -> Vec<f64> {
        let Some(&first) = due.first() else {
            return Vec::new();
        };
        instants
            .iter()
            .map(|&instant| {
                if instant >= first {
                    (instant - first).as_secs_f64() * 1e3
                } else {
                    -(first - instant).as_secs_f64() * 1e3
                }
            })
            .collect()
    };
    assert!(
        on_time,
        "arrived at {:?} ms, due at {:?} ms",
        since(arrivals),
        since(due)
    );
}
