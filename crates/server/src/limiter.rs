//! Spacing requests out to a rate-limited service: MusicBrainz allows one
//! request per second from an address, and answers more with 503s (and,
//! kept up, a ban); Discogs allows 60 a minute per token, and answers more
//! with 429s.
//!
//! # Lanes
//!
//! Every request is in one of two [`Lane`]s (#695). **Interactive**
//! requests are what a person waits for: the Add flow's lookups, a Pull's
//! diff, ripping's disc ID. **Background** ones are runs of hours, Scan
//! matching and Link searches (ADR 0014), which nobody watches request by
//! request. A background caller takes a turn only when no interactive one
//! has asked for it, so an interactive caller waits behind other
//! interactive ones and at most the one background request already
//! started, however many are queued. Both lanes share the spacing and any
//! [`hold_off`](RateLimiter::hold_off), so together they never go faster
//! than the service allows. A background caller waits as long as
//! interactive ones keep coming; they come from people, in bursts, so it
//! is accepted.
//!
//! An interactive caller is given its turn when it asks: the earliest one
//! no one else has, and it sleeps until then. A background caller is given
//! one only when the next turn has come and nobody has it, so it never
//! holds a future turn an interactive caller arriving meanwhile would
//! want. Background callers queue among themselves in the order they
//! asked.

use std::{sync::Mutex, time::Duration};

use tokio::time::{Instant, sleep_until};

/// Which queue a request waits in. See the module docs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Lane {
    /// What a person waits for: every request handler's.
    #[default]
    Interactive,
    /// Long runs, which take a turn only when no interactive request wants
    /// it.
    Background,
}

/// Lets one request start per interval, whoever asks. One limiter is shared
/// by every caller that counts against the same limit (MusicBrainz's lives
/// in its client, which lives in `AppState`; Discogs' client keeps one per
/// token), so concurrent requests queue up behind each other, interactive
/// ones in the order they asked and background ones after them ([`Lane`]).
#[derive(Debug)]
pub struct RateLimiter {
    interval: Duration,
    /// When the next turn no one has been given is. Only held for a moment,
    /// never across a sleep.
    next: Mutex<Instant>,
    /// Held by the background caller whose turn is next, while it waits:
    /// the others queue behind it (tokio's mutex is fair).
    background: tokio::sync::Mutex<()>,
}

impl RateLimiter {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            next: Mutex::new(Instant::now()),
            background: tokio::sync::Mutex::new(()),
        }
    }

    /// Wait for this caller's turn to send a request: at least the interval
    /// after the previous one started, no earlier than any
    /// [`hold_off`](Self::hold_off), and, in the background lane, only
    /// when no interactive caller has the turn.
    pub async fn wait(&self, lane: Lane) {
        match lane {
            Lane::Interactive => {
                let start = {
                    let mut next = self.next.lock().expect("never poisoned");
                    let start = (*next).max(Instant::now());
                    *next = start + self.interval;
                    start
                };
                sleep_for_turn(start).await;
            }
            Lane::Background => {
                let _queue = self.background.lock().await;
                let mut slept = false;
                loop {
                    let at = {
                        let mut next = self.next.lock().expect("never poisoned");
                        let now = Instant::now();
                        if *next <= now {
                            // Woken for the turn, it is the turn's time,
                            // which the timer may have fired a little after;
                            // otherwise the turn came before this caller
                            // asked, so it is now.
                            let start = if slept { *next } else { now };
                            *next = start + self.interval;
                            return;
                        }
                        *next
                    };
                    // Then look again: an interactive caller may have taken
                    // that turn meanwhile.
                    sleep_until(at).await;
                    slept = true;
                }
            }
        }
    }

    /// Whether nobody is waiting for a turn and the next one may start now:
    /// a new limiter would behave the same, so this one can go.
    pub fn is_idle(&self) -> bool {
        self.background.try_lock().is_ok()
            && *self.next.lock().expect("never poisoned") <= Instant::now()
    }

    /// Let no request start before `until`, as when the service answers
    /// `Retry-After`. Every caller backs off, in both lanes, not only the
    /// one told to; turns already given keep their time.
    pub fn hold_off(&self, until: Instant) {
        let mut next = self.next.lock().expect("never poisoned");
        if until > *next {
            *next = until;
        }
    }
}

/// Sleep until `start`. A turn that has come starts now, without a timer:
/// tokio's fire on their next whole millisecond, which a test's paused
/// clock, held still, never reaches.
async fn sleep_for_turn(start: Instant) {
    if start > Instant::now() {
        sleep_until(start).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    /// Callers in `lane`, one spawned per label, each answering its label
    /// and when its turn came.
    fn spawn_callers(
        limiter: &Arc<RateLimiter>,
        lane: Lane,
        labels: impl IntoIterator<Item = &'static str>,
    ) -> Vec<tokio::task::JoinHandle<(&'static str, Instant)>> {
        labels
            .into_iter()
            .map(|label| {
                let limiter = limiter.clone();
                tokio::spawn(async move {
                    limiter.wait(lane).await;
                    (label, Instant::now())
                })
            })
            .collect()
    }

    async fn turns(
        tasks: Vec<tokio::task::JoinHandle<(&'static str, Instant)>>,
        began: Instant,
    ) -> Vec<(&'static str, Duration)> {
        let mut turns = Vec::new();
        for task in tasks {
            let (label, at) = task.await.unwrap();
            turns.push((label, at - began));
        }
        turns.sort_by_key(|&(label, at)| (at, label));
        turns
    }

    /// Five callers at once, on tokio's paused clock: each starts a whole
    /// interval after the one before.
    #[tokio::test(start_paused = true)]
    async fn concurrent_callers_are_spaced_by_the_interval() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_secs(1)));
        let tasks: Vec<_> = (0..5)
            .map(|_| {
                let limiter = limiter.clone();
                tokio::spawn(async move {
                    limiter.wait(Lane::Interactive).await;
                    Instant::now()
                })
            })
            .collect();
        let mut starts = Vec::new();
        for task in tasks {
            starts.push(task.await.unwrap());
        }
        starts.sort();
        for pair in starts.windows(2) {
            assert!(
                pair[1] - pair[0] >= Duration::from_secs(1),
                "{:?} apart",
                pair[1] - pair[0]
            );
        }
    }

    /// The same on the real clock, briefly: a burst of three takes at least
    /// two intervals.
    #[tokio::test]
    async fn a_burst_takes_its_intervals_on_the_real_clock() {
        // Before the limiter, whose first turn is when it is made: taken
        // after it, a thread descheduled in between would count less than
        // the two intervals that follow.
        let began = std::time::Instant::now();
        let limiter = Arc::new(RateLimiter::new(Duration::from_millis(1000)));
        let tasks: Vec<_> = (0..3)
            .map(|turn| {
                let limiter = limiter.clone();
                let lane = if turn == 1 {
                    Lane::Background
                } else {
                    Lane::Interactive
                };
                tokio::spawn(async move { limiter.wait(lane).await })
            })
            .collect();
        for task in tasks {
            task.await.unwrap();
        }
        assert!(
            began.elapsed() >= Duration::from_secs(2),
            "{:?}",
            began.elapsed()
        );
    }

    /// A queue of background callers, and interactive ones arriving while
    /// it is worked through: each goes at the next turn, ahead of the
    /// background callers still waiting, which then carry on in their
    /// order. No two turns are closer than the interval.
    #[tokio::test(start_paused = true)]
    async fn interactive_callers_go_ahead_of_a_background_queue() {
        let second = Duration::from_secs(1);
        let limiter = Arc::new(RateLimiter::new(second));
        let began = Instant::now();
        let mut tasks = spawn_callers(&limiter, Lane::Background, ["b1", "b2", "b3", "b4", "b5"]);
        // Midway through the second's turn: the next turn is at 2 s.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        tasks.extend(spawn_callers(&limiter, Lane::Interactive, ["i1", "i2"]));
        let turns = turns(tasks, began).await;
        let secs = |s: u64| Duration::from_secs(s);
        assert_eq!(
            turns,
            [
                ("b1", secs(0)),
                ("b2", secs(1)),
                ("i1", secs(2)),
                ("i2", secs(3)),
                ("b3", secs(4)),
                ("b4", secs(5)),
                ("b5", secs(6)),
            ]
        );
    }

    /// An interactive caller arriving just after a background request
    /// started waits only for that one's interval.
    #[tokio::test(start_paused = true)]
    async fn an_interactive_caller_waits_for_one_background_request_at_most() {
        let second = Duration::from_secs(1);
        let limiter = Arc::new(RateLimiter::new(second));
        let began = Instant::now();
        let background = spawn_callers(&limiter, Lane::Background, ["b1", "b2", "b3"]);
        tokio::time::sleep(Duration::from_millis(10)).await;
        let started = Instant::now();
        limiter.wait(Lane::Interactive).await;
        assert_eq!(Instant::now() - started, Duration::from_millis(990));
        let turns = turns(background, began).await;
        assert_eq!(
            turns.iter().map(|&(_, at)| at).collect::<Vec<_>>(),
            [Duration::ZERO, 2 * second, 3 * second]
        );
    }

    /// A hold-off applies to both lanes, and to background callers already
    /// waiting.
    #[tokio::test(start_paused = true)]
    async fn holding_off_delays_both_lanes() {
        let second = Duration::from_secs(1);
        let limiter = Arc::new(RateLimiter::new(second));
        let began = Instant::now();
        limiter.wait(Lane::Interactive).await;
        let background = spawn_callers(&limiter, Lane::Background, ["b1", "b2"]);
        tokio::task::yield_now().await;
        limiter.hold_off(began + 10 * second);
        let interactive = spawn_callers(&limiter, Lane::Interactive, ["i1"]);
        let mut tasks = background;
        tasks.extend(interactive);
        let turns = turns(tasks, began).await;
        assert_eq!(
            turns,
            [
                ("i1", 10 * second),
                ("b1", 11 * second),
                ("b2", 12 * second)
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_limiter_is_idle_once_its_turn_comes() {
        let limiter = Arc::new(RateLimiter::new(Duration::from_secs(1)));
        assert!(limiter.is_idle());
        limiter.wait(Lane::Interactive).await;
        assert!(!limiter.is_idle(), "the next turn is a second away");
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(limiter.is_idle());
        limiter.hold_off(Instant::now() + Duration::from_secs(5));
        assert!(!limiter.is_idle());
        tokio::time::advance(Duration::from_secs(5)).await;
        assert!(limiter.is_idle());

        // Someone waiting for a turn has it, or holds the background queue.
        limiter.wait(Lane::Interactive).await;
        let waiting = tokio::spawn({
            let limiter = limiter.clone();
            async move { limiter.wait(Lane::Interactive).await }
        });
        tokio::task::yield_now().await;
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(!limiter.is_idle());
        waiting.await.unwrap();
        tokio::time::advance(Duration::from_secs(1)).await;
        assert!(limiter.is_idle());
        limiter.wait(Lane::Interactive).await;
        let waiting = tokio::spawn({
            let limiter = limiter.clone();
            async move { limiter.wait(Lane::Background).await }
        });
        tokio::task::yield_now().await;
        assert!(!limiter.is_idle());
        waiting.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn holding_off_delays_everyone() {
        let limiter = RateLimiter::new(Duration::from_secs(1));
        let began = Instant::now();
        limiter.wait(Lane::Interactive).await;
        limiter.hold_off(began + Duration::from_secs(10));
        limiter.wait(Lane::Background).await;
        assert!(Instant::now() - began >= Duration::from_secs(10));
        // An earlier hold-off doesn't bring the next turn forward.
        limiter.hold_off(began);
        let before = Instant::now();
        limiter.wait(Lane::Interactive).await;
        assert!(Instant::now() - before >= Duration::from_secs(1));
    }
}
