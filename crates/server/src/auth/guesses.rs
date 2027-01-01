//! Slowing down guesses at passwords (ADR 0023).
//!
//! Wrong tries are counted under a key, such as the username typed. The
//! first few are free. After them the key has to wait before each further
//! one, [`FIRST_WAIT`] and then twice as long each time, at most
//! [`LONGEST_WAIT`], so that a stranger can't lock anyone out for long. A try
//! made while waiting isn't checked and doesn't count. A right one clears the
//! count, and so does leaving the key alone for [`FORGET_AFTER`].
//!
//! A try counts as wrong from the moment it begins ([`Guesses::begin`]) until
//! it turns out right, so many sent at once get no more tries than the same
//! sent one after another.
//!
//! An address is a key too, where it's known whose it is. Many people may
//! share one, and a stranger may have a User of their own, so a right
//! password there only takes back its own try ([`Guess::not_wrong`]).
//!
//! The counts are in memory, so a restart forgets them. Keys are kept as
//! hashes, since people type their password in the username's place. At most
//! [`MAX_KEYS`] are kept: when they run out, the one with the fewest wrong
//! tries goes first, so making up usernames doesn't clear a real one's count.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use sha2::{Digest, Sha256};
use tokio::time::Instant;

/// The wait after the last free try.
pub const FIRST_WAIT: Duration = Duration::from_secs(5);
/// The longest wait.
pub const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// How long after its last try a key's count is forgotten. Longer than the
/// free tries would take with the longest wait before each, so pausing gives
/// nobody more tries than going on.
pub const FORGET_AFTER: Duration = Duration::from_secs(30 * 60);
/// The most keys counted at once.
const MAX_KEYS: usize = 10_000;

type Key = [u8; 32];

#[derive(Debug, Clone, Copy)]
struct Count {
    wrong: u32,
    last: Instant,
    /// When the next try may be made.
    next: Instant,
}

/// The wrong tries under each key.
#[derive(Debug)]
pub struct Guesses {
    /// How many wrong tries are free.
    free: u32,
    counts: Mutex<HashMap<Key, Count>>,
}

/// A try that has begun, and counts as wrong unless it is [`right`](Self::right).
#[derive(Debug)]
#[must_use]
pub struct Guess<'a> {
    guesses: &'a Guesses,
    key: Key,
    /// The count before it.
    before: Option<Count>,
    /// How many wrong tries there are with it.
    wrong: u32,
}

impl Guesses {
    pub fn new(free: u32) -> Self {
        Self {
            free,
            counts: Mutex::default(),
        }
    }

    /// How long `key` still has to wait, if it does.
    pub fn wait(&self, key: &str) -> Option<Duration> {
        let now = Instant::now();
        let next = self.lock().get(&hashed(key))?.next;
        (next > now).then(|| next - now)
    }

    /// Begin a try, or say how long `key` has to wait.
    pub fn begin(&self, key: &str) -> Result<Guess<'_>, Duration> {
        let key = hashed(key);
        let now = Instant::now();
        let mut counts = self.lock();
        let before = match counts.get(&key) {
            Some(count) if count.next > now => return Err(count.next - now),
            Some(count) if now - count.last < FORGET_AFTER => Some(*count),
            _ => None,
        };
        if counts.len() >= MAX_KEYS && !counts.contains_key(&key) {
            make_room(&mut counts, now);
        }
        let wrong = before.map_or(0, |count| count.wrong).saturating_add(1);
        counts.insert(
            key,
            Count {
                wrong,
                last: now,
                next: now + wait_after(wrong, self.free),
            },
        );
        Ok(Guess {
            guesses: self,
            key,
            before,
            wrong,
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Key, Count>> {
        self.counts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl Guess<'_> {
    /// It was right: forget the wrong ones before it.
    pub fn right(self) {
        self.guesses.lock().remove(&self.key);
    }

    /// It wasn't a wrong one, but those before it still count: as if it
    /// hadn't been made.
    pub fn not_wrong(self) {
        let mut counts = self.guesses.lock();
        let Some(count) = counts.get_mut(&self.key) else {
            return;
        };
        if count.wrong != self.wrong {
            // Others began meanwhile, and their wait stands.
            count.wrong = count.wrong.saturating_sub(1);
        } else if let Some(before) = self.before {
            *count = before;
        } else {
            counts.remove(&self.key);
        }
    }
}

/// How long to wait after `wrong` wrong tries, of which `free` are free.
fn wait_after(wrong: u32, free: u32) -> Duration {
    match wrong.checked_sub(free) {
        None => Duration::ZERO,
        // Six doublings are past the longest already.
        Some(over) => (FIRST_WAIT * 2u32.pow(over.min(6))).min(LONGEST_WAIT),
    }
}

/// Drop what is forgotten, or else the key with the fewest wrong tries, the
/// oldest of those.
fn make_room(counts: &mut HashMap<Key, Count>, now: Instant) {
    counts.retain(|_, count| now - count.last < FORGET_AFTER);
    if counts.len() >= MAX_KEYS {
        let least = counts
            .iter()
            .min_by_key(|(_, count)| (count.wrong, count.last))
            .map(|(key, _)| *key);
        if let Some(least) = least {
            counts.remove(&least);
        }
    }
}

fn hashed(key: &str) -> Key {
    Sha256::digest(key.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wrong(guesses: &Guesses, key: &str) -> Result<(), u64> {
        match guesses.begin(key) {
            Ok(_wrong) => Ok(()),
            Err(wait) => Err(wait.as_secs()),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn five_tries_are_free_and_then_the_wait_grows_to_a_minute() {
        let guesses = Guesses::new(5);
        for _ in 0..5 {
            assert_eq!(guesses.wait("kim"), None);
            assert_eq!(wrong(&guesses, "kim"), Ok(()));
        }
        for wait in [5, 10, 20, 40, 60, 60, 60] {
            assert_eq!(wrong(&guesses, "kim"), Err(wait));
            assert_eq!(guesses.wait("kim"), Some(Duration::from_secs(wait)));
            // Trying meanwhile doesn't make it longer.
            tokio::time::advance(Duration::from_secs(wait - 1)).await;
            assert_eq!(wrong(&guesses, "kim"), Err(1));
            // Nobody else waits.
            assert_eq!(guesses.wait("alex"), None);
            tokio::time::advance(Duration::from_secs(1)).await;
            assert_eq!(wrong(&guesses, "kim"), Ok(()));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_right_one_clears_the_count() {
        let guesses = Guesses::new(5);
        for _ in 0..4 {
            wrong(&guesses, "kim").unwrap();
        }
        guesses.begin("kim").unwrap().right();
        for _ in 0..5 {
            assert_eq!(wrong(&guesses, "kim"), Ok(()));
        }
        assert_eq!(wrong(&guesses, "kim"), Err(5));
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_isnt_wrong_leaves_the_count_as_it_was() {
        let guesses = Guesses::new(5);
        guesses.begin("home").unwrap().not_wrong();
        assert!(guesses.lock().is_empty());
        for _ in 0..5 {
            for _ in 0..10 {
                guesses.begin("home").unwrap().not_wrong();
            }
            assert_eq!(wrong(&guesses, "home"), Ok(()));
        }
        // Nor does one get around the wait, or add to it once it's over.
        assert_eq!(wrong(&guesses, "home"), Err(5));
        tokio::time::advance(Duration::from_secs(5)).await;
        for _ in 0..10 {
            guesses.begin("home").unwrap().not_wrong();
        }
        assert_eq!(wrong(&guesses, "home"), Ok(()));
        assert_eq!(wrong(&guesses, "home"), Err(10));
    }

    #[tokio::test(start_paused = true)]
    async fn one_that_isnt_wrong_among_others_takes_back_only_itself() {
        let guesses = Guesses::new(3);
        let first = guesses.begin("home").unwrap();
        wrong(&guesses, "home").unwrap();
        first.not_wrong();
        wrong(&guesses, "home").unwrap();
        wrong(&guesses, "home").unwrap();
        assert_eq!(wrong(&guesses, "home"), Err(5));
    }

    #[tokio::test(start_paused = true)]
    async fn tries_at_once_get_no_more_than_in_turn() {
        let guesses = Guesses::new(5);
        let begun: Vec<_> = (0..100).filter_map(|_| guesses.begin("kim").ok()).collect();
        assert_eq!(begun.len(), 5);
    }

    #[tokio::test(start_paused = true)]
    async fn a_count_is_forgotten_in_time() {
        let guesses = Guesses::new(5);
        for _ in 0..5 {
            wrong(&guesses, "kim").unwrap();
        }
        tokio::time::advance(FORGET_AFTER).await;
        for _ in 0..5 {
            assert_eq!(wrong(&guesses, "kim"), Ok(()));
        }
        assert_eq!(wrong(&guesses, "kim"), Err(5));
    }

    #[tokio::test(start_paused = true)]
    async fn made_up_keys_dont_push_out_a_real_ones_count() {
        let guesses = Guesses::new(5);
        for _ in 0..5 {
            wrong(&guesses, "kim").unwrap();
        }
        for n in 0..MAX_KEYS + 10 {
            wrong(&guesses, &format!("made-up-{n}")).unwrap();
        }
        assert!(guesses.lock().len() <= MAX_KEYS);
        assert!(guesses.wait("kim").is_some());
    }
}
