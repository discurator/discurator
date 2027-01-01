//! How long to wait before reconnecting.
//!
//! Each failed attempt doubles the wait, up to a cap, and the actual wait is
//! drawn from the upper half of it ("equal jitter"): Agents that lost the
//! server together don't come back in lockstep, and no wait is ever close to
//! zero. A refusal that retrying soon won't fix (a protocol mismatch, a
//! revoked token) waits the long [`Backoff::refused`] interval instead.

use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Backoff {
    /// The cap for the first retry.
    pub initial: Duration,
    /// The cap never grows past this.
    pub max: Duration,
    /// The cap after a refusal.
    pub refused: Duration,
    /// Failed attempts since the last reset.
    attempts: u32,
}

impl Default for Backoff {
    fn default() -> Self {
        Self::new(
            Duration::from_secs(1),
            Duration::from_secs(60),
            Duration::from_secs(300),
        )
    }
}

impl Backoff {
    pub fn new(initial: Duration, max: Duration, refused: Duration) -> Self {
        Self {
            initial,
            max,
            refused,
            attempts: 0,
        }
    }

    /// The wait before the next attempt, after a failure. `jitter` is a
    /// random number in `[0, 1)`.
    pub fn next(&mut self, jitter: f64) -> Duration {
        let cap = self
            .initial
            .saturating_mul(2u32.saturating_pow(self.attempts))
            .min(self.max);
        self.attempts = self.attempts.saturating_add(1);
        spread(cap, jitter)
    }

    /// The wait after a refusal that retrying soon won't fix. It doesn't
    /// count as an attempt.
    pub fn refused(&self, jitter: f64) -> Duration {
        spread(self.refused, jitter)
    }

    /// Start again from [`initial`](Self::initial): after a connection that
    /// worked for a while.
    pub fn reset(&mut self) {
        self.attempts = 0;
    }
}

/// Somewhere in the upper half of `cap`.
fn spread(cap: Duration, jitter: f64) -> Duration {
    let half = cap / 2;
    half + half.mul_f64(jitter.clamp(0.0, 1.0))
}

/// A random number in `[0, 1)`, from the operating system.
pub fn jitter() -> f64 {
    // The top 53 bits make an evenly spread f64. Without randomness, the
    // middle of the range will do.
    getrandom::u64().map_or(0.5, |n| (n >> 11) as f64 / (1u64 << 53) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(n: f64) -> Duration {
        Duration::from_secs_f64(n)
    }

    #[test]
    fn waits_double_up_to_the_cap() {
        let mut backoff = Backoff::default();
        // With the most jitter, each wait is its whole cap.
        let waits: Vec<_> = (0..9).map(|_| backoff.next(1.0)).collect();
        assert_eq!(
            waits,
            [1.0, 2.0, 4.0, 8.0, 16.0, 32.0, 60.0, 60.0, 60.0].map(secs)
        );
    }

    #[test]
    fn jitter_keeps_each_wait_in_the_upper_half_of_its_cap() {
        let mut low = Backoff::default();
        let mut middle = Backoff::default();
        for cap in [1.0, 2.0, 4.0, 8.0] {
            assert_eq!(low.next(0.0), secs(cap / 2.0));
            assert_eq!(middle.next(0.5), secs(cap * 0.75));
        }
        // Out-of-range jitter is clamped rather than trusted.
        assert_eq!(Backoff::default().next(-3.0), secs(0.5));
        assert_eq!(Backoff::default().next(7.0), secs(1.0));
    }

    #[test]
    fn resetting_starts_again_from_the_initial_wait() {
        let mut backoff = Backoff::default();
        for _ in 0..5 {
            backoff.next(1.0);
        }
        backoff.reset();
        assert_eq!(backoff.next(1.0), secs(1.0));
    }

    #[test]
    fn refusals_wait_long_and_dont_count_as_attempts() {
        let mut backoff = Backoff::default();
        assert_eq!(backoff.refused(0.0), secs(150.0));
        assert_eq!(backoff.refused(1.0), secs(300.0));
        assert_eq!(backoff.next(1.0), secs(1.0));
    }

    #[test]
    fn many_failures_dont_overflow() {
        let mut backoff = Backoff::default();
        for _ in 0..1000 {
            assert!(backoff.next(1.0) <= secs(60.0));
        }
    }

    #[test]
    fn jitter_is_in_range() {
        for _ in 0..1000 {
            let jitter = jitter();
            assert!((0.0..1.0).contains(&jitter), "{jitter}");
        }
    }
}
