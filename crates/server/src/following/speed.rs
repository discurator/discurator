//! How a file goes between two Agents ([`Line`]): until it is there, or the
//! server ends it where it is; and to a Mirror (#1175) how fast: the highest
//! speed it may have, which the server keeps to by itself, and the speed seen.
//!
//! - **Ended part way** ([`Line::passed`], #1287): an Agent stops between
//!   files, and one can take hours. So the server looks every second whether
//!   the file still is the job's that asked for it, and that job isn't to
//!   stop, and otherwise reads or writes no more of it. What has come stays.
//! - **Each leg on its own.** What the source's Agent sends is read no
//!   faster than that, and what the Mirror's fetches is written no faster:
//!   either may be the one over a line others use. The two run at the same
//!   time.
//! - **An average over seconds.** After each part of a file the leg waits as
//!   long as that part takes at the speed ([`Speed::next`]), and parts are
//!   small ([`Line::part`]), so a connection is never without a byte for
//!   long. An Agent sends pieces of 8 MiB and gets an answer to each, for
//!   which it waits two minutes and a proxy often one: hence [`LEAST`].
//! - **What a line carries ahead of that** is what the machines between hold
//!   back themselves: the server's own network buffer, a few MB at most, or
//!   a whole piece in a proxy that takes a request in before it passes it on.
//! - **It is kept in memory,** by library: a changed setting is heeded by
//!   the file under way ([`Speed::set`]).
//! - **The speed seen** ([`Seen`]) is what arrived, over the time files were
//!   under way on either leg and between them.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use tokio::time::Instant;

use crate::AppState;

/// Which of the two ways of a relayed file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Leg {
    /// From the source's Agent to the server.
    Sending,
    /// From the server to the Mirror's Agent.
    Fetching,
}

/// `mbit` Mbit/s, in bytes.
pub(super) fn bytes_per_second(mbit: u32) -> f64 {
    f64::from(mbit) * 125_000.0
}

/// The least that a highest speed may be, in Mbit/s: a piece takes 34 seconds
/// at it.
pub(super) const LEAST: u32 = 2;

/// The most read or written of a file at once.
const PART: usize = 1 << 20;

/// A pause between two parts longer than this isn't part of copying.
const PAUSE: Duration = Duration::from_secs(60);

/// How much time of copying is noted at once.
const NOTED: Duration = Duration::from_secs(2);

/// How fast each following library's files go.
#[derive(Clone, Default)]
pub(crate) struct Speed(Arc<Mutex<Speeds>>);

#[derive(Default)]
struct Speeds {
    libraries: HashMap<i64, One>,
}

#[derive(Default)]
struct One {
    max: Option<u32>,
    /// When the next part may go, by leg.
    free: [Option<Instant>; 2],
    seen: Seen,
}

/// What was copied, and in how long, since that was last noted.
#[derive(Default)]
struct Seen {
    last: Option<Instant>,
    bytes: u64,
    time: Duration,
}

impl Speed {
    /// The library's highest speed is `max` Mbit/s from now on.
    pub fn set(&self, library_id: i64, max: Option<u32>) {
        let mut speeds = self.0.lock().expect("not poisoned");
        speeds.libraries.entry(library_id).or_default().max = max;
    }

    /// `bytes` of the library's went by on `leg`: when the next may.
    fn next(&self, library_id: i64, leg: Leg, bytes: usize) -> Option<Instant> {
        let mut speeds = self.0.lock().expect("not poisoned");
        let one = speeds.libraries.entry(library_id).or_default();
        let max = one.max?;
        let now = Instant::now();
        let free = &mut one.free[leg as usize];
        let from = free.map_or(now, |free| free.max(now));
        let next = from + Duration::from_secs_f64(bytes as f64 / bytes_per_second(max));
        *free = Some(next);
        Some(next)
    }

    /// Count `bytes` that went by on `leg`. What was copied and in how many
    /// seconds, once there is enough of it to note.
    fn count(&self, library_id: i64, leg: Leg, bytes: usize) -> Option<(f64, f64)> {
        let mut speeds = self.0.lock().expect("not poisoned");
        let seen = &mut speeds.libraries.entry(library_id).or_default().seen;
        let now = Instant::now();
        let since = seen.last.map_or(Duration::ZERO, |last| now - last);
        seen.last = Some(now);
        if since <= PAUSE {
            seen.time += since;
        }
        if leg == Leg::Fetching {
            seen.bytes += bytes as u64;
        }
        (seen.time >= NOTED).then(|| {
            let noted = (seen.bytes as f64, seen.time.as_secs_f64());
            (seen.bytes, seen.time) = (0, Duration::ZERO);
            noted
        })
    }

    /// Wait until more than the `bytes` that went by on `leg` may.
    async fn wait(&self, library_id: i64, leg: Leg, bytes: usize) {
        if let Some(next) = self.next(library_id, leg, bytes) {
            tokio::time::sleep_until(next).await;
        }
    }
}

/// How often it is looked whether a file under way is to end.
const LOOKS: Duration = Duration::from_secs(1);

/// The file isn't to go on: its job is to stop, or it isn't its job's any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Ended;

/// One leg of a file between two Agents, for one of its jobs.
pub(crate) struct Line {
    state: AppState,
    transfer_file: i64,
    job_id: i64,
    leg: Leg,
    /// For one on its way to a Mirror, or back from it.
    mirror: Option<Mirror>,
    looked: Instant,
}

/// The Mirror a file goes to or comes from.
#[derive(Clone, Copy)]
pub(crate) struct Mirror {
    pub library_id: i64,
    /// Whether it counts for how fast the Mirror is brought in step: what is
    /// restored from it goes the other way.
    pub seen: bool,
}

impl Line {
    pub fn new(
        state: &AppState,
        transfer_file: i64,
        job_id: i64,
        leg: Leg,
        mirror: Option<Mirror>,
    ) -> Self {
        Self {
            state: state.clone(),
            transfer_file,
            job_id,
            leg,
            mirror,
            looked: Instant::now(),
        }
    }

    /// How much to read or write at once: half a second of it.
    pub fn part(&self) -> usize {
        let speeds = self.state.following.speed.0.lock().expect("not poisoned");
        part(self.mirror.and_then(|mirror| {
            let one = speeds.libraries.get(&mirror.library_id)?;
            one.max
        }))
    }

    /// `bytes` went by: wait until more may. [`Ended`] when no more is to.
    pub async fn passed(&mut self, bytes: usize) -> Result<(), Ended> {
        if let Some(mirror) = self.mirror {
            self.slowed(mirror, bytes).await;
        }
        if self.looked.elapsed() < LOOKS {
            return Ok(());
        }
        let goes = self.goes().await;
        self.looked = Instant::now();
        match goes {
            Ok(false) => Err(Ended),
            Ok(true) => Ok(()),
            Err(error) => {
                // The next look says.
                tracing::warn!(file = self.transfer_file, %error, "couldn't see whether a file is to go on");
                Ok(())
            }
        }
    }

    async fn slowed(&self, mirror: Mirror, bytes: usize) {
        let speed = &self.state.following.speed;
        speed.wait(mirror.library_id, self.leg, bytes).await;
        if mirror.seen
            && let Some((bytes, seconds)) = speed.count(mirror.library_id, self.leg, bytes)
        {
            let (db, library_id) = (self.state.db.clone(), mirror.library_id);
            tokio::spawn(async move {
                if let Err(error) = note(&db, library_id, bytes, seconds).await {
                    tracing::warn!(library = library_id, %error, "couldn't note how fast it copies");
                }
            });
        }
    }

    /// Whether the file is still its job's, and that isn't to stop.
    async fn goes(&self) -> sqlx::Result<bool> {
        sqlx::query_scalar!(
            r#"SELECT EXISTS (
                   SELECT 1 FROM transfer_files f
                   JOIN transfers t ON t.id = f.transfer_id JOIN jobs j ON j.id = f.job_id
                   WHERE f.id = $1 AND j.id = $2 AND NOT t.held AND NOT j.cancel_requested)
                   AS "goes!""#,
            self.transfer_file,
            self.job_id,
        )
        .fetch_one(&self.state.db)
        .await
    }
}

fn part(max: Option<u32>) -> usize {
    max.map_or(PART, |max| {
        (bytes_per_second(max) / 2.0).min(PART as f64) as usize
    })
}

/// The library `library_id` was brought `bytes` in `seconds`. What came a
/// quarter of an hour of copying before counts for a third by now.
pub(super) async fn note(
    db: impl sqlx::PgExecutor<'_>,
    library_id: i64,
    bytes: f64,
    seconds: f64,
) -> sqlx::Result<()> {
    sqlx::query!(
        "UPDATE following_libraries SET
             copied_bytes = copied_bytes * exp(-least($3::double precision, 9000) / 900) + $2,
             copied_seconds = copied_seconds * exp(-least($3, 9000) / 900) + $3
         WHERE media_library_id = $1",
        library_id,
        bytes,
        seconds,
    )
    .execute(db)
    .await
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Send `bytes` in parts of `part` on `leg`: how long it took.
    async fn send(speed: &Speed, leg: Leg, bytes: usize, part: usize) -> Duration {
        let began = Instant::now();
        let mut left = bytes;
        while left > 0 {
            let now = left.min(part);
            speed.wait(1, leg, now).await;
            left -= now;
        }
        began.elapsed()
    }

    #[tokio::test(start_paused = true)]
    async fn each_leg_keeps_to_the_speed() {
        let speed = Speed::default();
        speed.set(1, Some(20));
        // 25 MB at 20 Mbit/s are 10 seconds, on both legs at the same time.
        let (sent, fetched) = tokio::join!(
            send(&speed, Leg::Sending, 25_000_000, 300_000),
            send(&speed, Leg::Fetching, 25_000_000, part(Some(20))),
        );
        for took in [sent, fetched] {
            assert!((took.as_secs_f64() - 10.0).abs() < 0.1, "{took:?}");
        }
        // Another library's aren't slowed, nor are these without a limit.
        speed.wait(2, Leg::Sending, 1 << 30).await;
        speed.set(1, None);
        assert_eq!(
            send(&speed, Leg::Sending, 1 << 30, PART).await,
            Duration::ZERO
        );
    }

    #[tokio::test(start_paused = true)]
    async fn time_without_copying_is_not_made_up_for() {
        let speed = Speed::default();
        speed.set(1, Some(8));
        send(&speed, Leg::Sending, 1_000_000, 100_000).await;
        tokio::time::sleep(Duration::from_secs(600)).await;
        let took = send(&speed, Leg::Sending, 1_000_000, 100_000).await;
        assert!((took.as_secs_f64() - 1.0).abs() < 0.01, "{took:?}");
    }

    #[test]
    fn a_connection_is_never_long_without_a_byte() {
        for max in [LEAST, 20, 10_000] {
            let waits = part(Some(max)) as f64 / bytes_per_second(max);
            assert!(waits <= 0.5, "{max}: {waits}");
        }
        // A whole piece goes well within the time an Agent waits for it.
        let piece = discurator_protocol::jobs::TRANSFER_PIECE_BYTES as f64;
        assert!(piece / bytes_per_second(LEAST) < 45.0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_speed_seen_leaves_pauses_out() {
        let speed = Speed::default();
        let mut noted = (0.0, 0.0);
        let mut count = |leg, bytes| {
            if let Some((bytes, seconds)) = speed.count(1, leg, bytes) {
                noted = (noted.0 + bytes, noted.1 + seconds);
            }
        };
        // Sent for 10 seconds and then fetched for 10, twice, an hour apart.
        for _ in 0..2 {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            for leg in [Leg::Sending, Leg::Fetching] {
                for _ in 0..10 {
                    count(leg, 1000);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
        // 20,000 bytes arrived in the 40 seconds.
        assert!((noted.1 - 38.0).abs() < 3.0, "{noted:?}");
        assert!((noted.0 / noted.1 - 500.0).abs() < 60.0, "{noted:?}");
    }
}
