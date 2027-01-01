//! The hours a Mirror on another Agent may copy in (#1175), and how long
//! what it lacks takes in them.
//!
//! They are of the server's own time zone, as schedules are, and may cross
//! midnight. Outside them nothing new is sent, as while the source's Agent is
//! away, and the Transfer under way is held ([`super::hold`]). One that is
//! doesn't stand in the way of the library's other jobs: renames and removals
//! send no files.

use chrono::{DateTime, Days, Duration, Local, TimeZone, Timelike, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::{AppState, error::ApiError, media_libraries::schedule::at};

/// The hours copying may take place in: from `from` until `to`, of the
/// server's own time, across midnight when `to` is the smaller one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
#[schema(example = json!({"from": 22, "to": 6}))]
pub struct CopyingHours {
    /// The hour it may start, 0 to 23.
    #[schema(minimum = 0, maximum = 23)]
    pub from: u8,
    /// The hour it has to stop, 0 to 23, and another than `from`.
    #[schema(minimum = 0, maximum = 23)]
    pub to: u8,
}

impl CopyingHours {
    /// As its two columns say.
    pub(crate) fn of(from: Option<i16>, to: Option<i16>) -> Option<Self> {
        Some(Self {
            from: u8::try_from(from?).ok()?,
            to: u8::try_from(to?).ok()?,
        })
    }

    /// `BadRequest` saying what is wrong with them.
    pub(super) fn check(self) -> Result<(), ApiError> {
        if self.from > 23 || self.to > 23 {
            return Err(ApiError::BadRequest(format!(
                "copying hours are 0 to 23, not from {} to {}",
                self.from, self.to
            )));
        }
        if self.from == self.to {
            return Err(ApiError::BadRequest(
                "copying hours start and end at different hours: for any time, have none"
                    .to_owned(),
            ));
        }
        Ok(())
    }

    /// Whether it may copy at `now`.
    pub(crate) fn open<Z: TimeZone>(self, zone: &Z, now: DateTime<Utc>) -> bool {
        let hour = now.with_timezone(zone).hour() as u8;
        if self.from < self.to {
            (self.from..self.to).contains(&hour)
        } else {
            hour >= self.from || hour < self.to
        }
    }

    /// When it may copy again; `None` while it may.
    pub(crate) fn opens_at<Z: TimeZone>(
        self,
        zone: &Z,
        now: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        if self.open(zone, now) {
            return None;
        }
        // An hour that a change of clocks skips can be all there is of a
        // day's.
        next(self.from, zone, now).find(|at| self.open(zone, *at))
    }

    /// When `seconds` of copying are done, from `now` on; `None` for in
    /// longer than anyone would wait for.
    fn done_at<Z: TimeZone>(
        self,
        zone: &Z,
        now: DateTime<Utc>,
        seconds: f64,
    ) -> Option<DateTime<Utc>> {
        let mut left = seconds;
        let mut from = now;
        for _ in 0..MOST_DAYS {
            from = self.opens_at(zone, from).unwrap_or(from);
            let until = next(self.to, zone, from).next()?;
            let open = (until - from).as_seconds_f64();
            if left <= open {
                return later(from, left);
            }
            left -= open;
            from = until;
        }
        None
    }
}

/// How far ahead an estimate goes: ten years.
const MOST_DAYS: u32 = 3650;

/// The times `hour` strikes in `zone` after `now`, the next few days.
fn next<Z: TimeZone>(
    hour: u8,
    zone: &Z,
    now: DateTime<Utc>,
) -> impl Iterator<Item = DateTime<Utc>> {
    let today = now.with_timezone(zone).date_naive();
    (0..4)
        .filter_map(move |ahead| at(zone, today.checked_add_days(Days::new(ahead))?, hour))
        .filter(move |at| *at > now)
}

fn later(from: DateTime<Utc>, seconds: f64) -> Option<DateTime<Utc>> {
    (seconds < f64::from(MOST_DAYS) * 86_400.0)
        .then(|| from + Duration::seconds(seconds.ceil() as i64))
}

/// How long it takes to bring a following library what it lacks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
pub struct Estimate {
    /// The speed it goes by: the one seen lately, or the highest it may
    /// have if that is less.
    #[schema(example = 2350000)]
    pub bytes_per_second: i64,
    /// How long from now, with the hours it may not copy in.
    #[schema(example = 214000)]
    pub seconds: i64,
    /// When that is.
    pub done_at: DateTime<Utc>,
}

/// The least time of copying a speed is told from, in seconds.
const ENOUGH: f64 = 2.0;

/// How long `bytes` take, where `seen` were copied in how many seconds.
/// `None` for no bytes, or with nothing to go by.
pub(super) fn estimate<Z: TimeZone>(
    bytes: i64,
    seen: (f64, f64),
    max_mbit_per_second: Option<u32>,
    hours: Option<CopyingHours>,
    zone: &Z,
    now: DateTime<Utc>,
) -> Option<Estimate> {
    let (copied, seconds) = seen;
    if bytes <= 0 || seconds < ENOUGH || copied < 1.0 {
        return None;
    }
    let mut speed = copied / seconds;
    if let Some(max) = max_mbit_per_second {
        speed = speed.min(super::speed::bytes_per_second(max));
    }
    let takes = bytes as f64 / speed;
    let done_at = match hours {
        Some(hours) => hours.done_at(zone, now, takes)?,
        None => later(now, takes)?,
    };
    Some(Estimate {
        bytes_per_second: (speed as i64).max(1),
        seconds: (done_at - now).num_seconds(),
        done_at,
    })
}

/// How long until the library `library_id` may copy again; `None` when it
/// may, or has no hours that count.
pub(super) async fn wait(state: &AppState, library_id: i64) -> sqlx::Result<Option<Duration>> {
    let row = sqlx::query!(
        "SELECT f.copy_from, f.copy_to FROM following_libraries f
         JOIN media_libraries l ON l.id = f.media_library_id
         JOIN media_libraries s ON s.id = f.source_media_library_id
         WHERE f.media_library_id = $1 AND l.agent_id <> s.agent_id",
        library_id
    )
    .fetch_optional(&state.db)
    .await?;
    let now = state.following.now();
    Ok(row
        .and_then(|row| CopyingHours::of(row.copy_from, row.copy_to))
        .and_then(|hours| hours.opens_at(&Local, now))
        .map(|at| at - now))
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    const NIGHT: CopyingHours = CopyingHours { from: 22, to: 6 };
    const DAY: CopyingHours = CopyingHours { from: 9, to: 17 };

    fn utc(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn a_window_across_midnight_opens_and_closes() {
        for (now, open) in [
            ("2026-12-30T21:59:59Z", false),
            ("2026-12-30T22:00:00Z", true),
            ("2026-12-31T00:30:00Z", true),
            ("2026-12-31T05:59:59Z", true),
            ("2026-12-31T06:00:00Z", false),
            ("2026-12-31T12:00:00Z", false),
        ] {
            assert_eq!(NIGHT.open(&Utc, utc(now)), open, "{now}");
            let opens = NIGHT.opens_at(&Utc, utc(now));
            assert_eq!(opens.is_none(), open, "{now}");
        }
        assert_eq!(
            NIGHT.opens_at(&Utc, utc("2026-12-31T06:00:00Z")),
            Some(utc("2026-12-31T22:00:00Z"))
        );
    }

    #[test]
    fn one_within_a_day_opens_again_the_next() {
        assert!(DAY.open(&Utc, utc("2026-12-30T09:00:00Z")));
        assert!(!DAY.open(&Utc, utc("2026-12-30T17:00:00Z")));
        assert_eq!(
            DAY.opens_at(&Utc, utc("2026-12-30T17:00:00Z")),
            Some(utc("2026-12-31T09:00:00Z"))
        );
        // They are the server's own hours: 09:00 at UTC+2 is 07:00 UTC.
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(
            DAY.opens_at(&zone, utc("2026-12-30T06:59:00Z")),
            Some(utc("2026-12-30T07:00:00Z"))
        );
    }

    #[test]
    fn hours_that_make_no_sense_are_refused() {
        assert!(NIGHT.check().is_ok());
        assert!(CopyingHours { from: 3, to: 3 }.check().is_err());
        assert!(CopyingHours { from: 24, to: 3 }.check().is_err());
        assert!(CopyingHours { from: 3, to: 24 }.check().is_err());
    }

    #[test]
    fn an_estimate_goes_by_the_speed_and_the_hours() {
        let now = utc("2026-12-30T12:00:00Z");
        let of = |bytes, seen, max, hours| estimate(bytes, seen, max, hours, &Utc, now);
        // Nothing to go by, or nothing to do.
        assert_eq!(of(1000, (0.0, 0.0), None, None), None);
        assert_eq!(of(1000, (500.0, 1.0), None, None), None);
        assert_eq!(of(0, (1000.0, 10.0), None, None), None);

        let plain = of(3_600_000, (10_000.0, 10.0), None, None).unwrap();
        assert_eq!((plain.bytes_per_second, plain.seconds), (1000, 3600));
        assert_eq!(plain.done_at, utc("2026-12-30T13:00:00Z"));

        // 1 Mbit/s is 125,000 bytes a second.
        let slow = of(125_000_000, (1e9, 10.0), Some(1), None).unwrap();
        assert_eq!((slow.bytes_per_second, slow.seconds), (125_000, 1000));

        // Ten hours of copying are the night's eight and two of the next.
        let nights = of(36_000_000, (10_000.0, 10.0), None, Some(NIGHT)).unwrap();
        assert_eq!(nights.done_at, utc("2027-01-01T00:00:00Z"));
        // From within them, what is left of them counts.
        let within = estimate(
            3_600_000 * 7,
            (10_000.0, 10.0),
            None,
            Some(NIGHT),
            &Utc,
            utc("2026-12-31T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(within.done_at, utc("2026-12-31T23:00:00Z"));
        // Longer than anyone would wait.
        assert_eq!(of(i64::MAX, (10.0, 10.0), None, Some(NIGHT)), None);
        assert_eq!(of(i64::MAX, (10.0, 10.0), None, None), None);
    }
}
