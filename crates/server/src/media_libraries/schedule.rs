//! Scheduled Scans and verifies, per Media library (#504).
//!
//! An Administrator gives a library a **Scan schedule** (daily, or weekly on a
//! day) and a **Verify schedule** (weekly on a day, or monthly on a day of the
//! month), each at an hour of the server's own time zone, 03:00 unless
//! said otherwise. They are fields of the library's `PUT`, and so of its
//! history. A month without the day runs on its last day; an hour that a
//! change of clocks skips runs an hour later, and one it repeats runs the
//! first time.
//!
//! **What is due** ([`due`]) is worked out from the database each time,
//! never from a timer held in memory, so a restart neither misses a run
//! nor makes one twice: the latest time the schedule fell due, if that is
//! after the schedule was set and after the last scheduled run of its kind,
//! both the time it was for (`scans.scheduled_for`,
//! `bulk_jobs.scheduled_for`) and the time it ended. A run whose Agent is
//! offline is queued like any job and waits for it, and while one of its
//! kind is running or queued for the library (by hand or scheduled), no
//! other starts. So the times missed while the Agent was away make one run
//! between them, the one that waited, not one each.
//!
//! [`start`] looks every minute ([`run_due`]). A scheduled Scan starts as
//! Start Scan does ([`scans::start_as`]), with the schedule's Collection
//! for proposed Digital Copies and looking up, its matching in the
//! background lane as every Scan's is (#695). A scheduled Verify is a bulk
//! verify of every Holding of the library ([`bulk::create`]), executed as
//! soon as it is planned. Each is made by the User who set the schedule,
//! and its jobs are marked `scheduled`. What they find is told to
//! Administrators as live events ([`LiveEvent::ScheduledScanFoundAlbums`],
//! [`LiveEvent::ScheduledVerifyFoundProblems`]), and the library's
//! `scheduled_scan` and `scheduled_verify` say how the last ones went.

use std::{collections::HashSet, sync::Mutex, time::Duration};

use chrono::{
    DateTime, Datelike, Days, LocalResult, NaiveDate, NaiveTime, TimeZone, Utc, Weekday as Day,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgConnection;
use utoipa::ToSchema;

use crate::{
    AppState,
    bulk::{self, BulkAction, NewBulkJob},
    error::ApiError,
    scans::{self, StartScan},
};

/// How often [`start`] looks for what is due.
pub const LOOK_EVERY: Duration = Duration::from_secs(60);

/// The hour a schedule runs at unless it says otherwise.
pub const DEFAULT_HOUR: u8 = 3;

/// A day of the week.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl From<Weekday> for Day {
    fn from(day: Weekday) -> Self {
        match day {
            Weekday::Monday => Day::Mon,
            Weekday::Tuesday => Day::Tue,
            Weekday::Wednesday => Day::Wed,
            Weekday::Thursday => Day::Thu,
            Weekday::Friday => Day::Fri,
            Weekday::Saturday => Day::Sat,
            Weekday::Sunday => Day::Sun,
        }
    }
}

/// How often a Scan schedule runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ScanEvery {
    Daily,
    /// On `weekday`.
    Weekly,
}

/// How often a Verify schedule runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum VerifyEvery {
    /// On `weekday`.
    Weekly,
    /// On `day` of the month.
    Monthly,
}

fn default_hour() -> u8 {
    DEFAULT_HOUR
}

/// When a library is scanned by itself. In a response it also says who set
/// it, when, and when it next runs; a request leaves those out (they are
/// ignored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"every": "weekly", "weekday": "sunday", "hour": 3, "collection_id": 2}))]
pub struct ScanSchedule {
    pub every: ScanEvery,
    /// For `weekly` only: the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<Weekday>,
    /// 0 to 23, the server's time; default 3.
    #[serde(default = "default_hour")]
    pub hour: u8,
    /// Where its review proposes new Digital Copies, as Start Scan asks;
    /// `null` for none. A Collection deleted since is none.
    #[serde(default)]
    pub collection_id: Option<i64>,
    /// The User who set it, whose its runs are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub set_by: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub set_at: Option<DateTime<Utc>>,
    /// When it next falls due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub next_at: Option<DateTime<Utc>>,
}

/// When every Holding of a library is verified by itself. In a response it
/// also says who set it, when, and when it next runs; a request leaves
/// those out (they are ignored).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[schema(example = json!({"every": "monthly", "day": 1, "hour": 3}))]
pub struct VerifySchedule {
    pub every: VerifyEvery,
    /// For `weekly` only: the day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weekday: Option<Weekday>,
    /// For `monthly` only: 1 to 31. A month without it runs on its last
    /// day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<u8>,
    /// 0 to 23, the server's time; default 3.
    #[serde(default = "default_hour")]
    pub hour: u8,
    /// The User who set it, whose its runs are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub set_by: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub set_at: Option<DateTime<Utc>>,
    /// When it next falls due.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(read_only)]
    pub next_at: Option<DateTime<Utc>>,
}

/// Which days a schedule falls due on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rule {
    Daily,
    Weekly(Day),
    /// The day of the month, or its last day when it has fewer.
    Monthly(u8),
}

impl Rule {
    fn falls_on(self, date: NaiveDate) -> bool {
        match self {
            Self::Daily => true,
            Self::Weekly(day) => date.weekday() == day,
            Self::Monthly(day) => {
                let last = last_day(date);
                date.day() == u32::from(day).min(last)
            }
        }
    }
}

/// The last day of `date`'s month.
fn last_day(date: NaiveDate) -> u32 {
    let first = date.with_day(1).expect("every month has a first day");
    let next = first
        .checked_add_months(chrono::Months::new(1))
        .expect("a date chrono can hold");
    next.pred_opt().expect("a date chrono can hold").day()
}

fn check_hour(hour: u8) -> Result<(), ApiError> {
    if hour > 23 {
        return Err(ApiError::BadRequest(format!(
            "a schedule's hour is 0 to 23, not {hour}"
        )));
    }
    Ok(())
}

impl ScanSchedule {
    /// The schedule, checked; `BadRequest` saying what is wrong.
    pub fn rule(&self) -> Result<Rule, ApiError> {
        check_hour(self.hour)?;
        match (self.every, self.weekday) {
            (ScanEvery::Daily, None) => Ok(Rule::Daily),
            (ScanEvery::Daily, Some(_)) => Err(ApiError::BadRequest(
                "a daily Scan schedule has no weekday".to_owned(),
            )),
            (ScanEvery::Weekly, Some(day)) => Ok(Rule::Weekly(day.into())),
            (ScanEvery::Weekly, None) => Err(ApiError::BadRequest(
                "a weekly Scan schedule needs its weekday".to_owned(),
            )),
        }
    }

    /// What is stored, and kept in the history: the settings alone.
    pub fn stored(&self) -> Value {
        serde_json::to_value(Self {
            set_by: None,
            set_at: None,
            next_at: None,
            ..self.clone()
        })
        .expect("a schedule serialises")
    }
}

impl VerifySchedule {
    /// What a new Mirror gets: the 1st of each month at 03:00.
    pub fn monthly() -> Self {
        Self {
            every: VerifyEvery::Monthly,
            weekday: None,
            day: Some(1),
            hour: default_hour(),
            set_by: None,
            set_at: None,
            next_at: None,
        }
    }

    /// The schedule, checked; `BadRequest` saying what is wrong.
    pub fn rule(&self) -> Result<Rule, ApiError> {
        check_hour(self.hour)?;
        match (self.every, self.weekday, self.day) {
            (VerifyEvery::Weekly, Some(day), None) => Ok(Rule::Weekly(day.into())),
            (VerifyEvery::Weekly, None, _) => Err(ApiError::BadRequest(
                "a weekly Verify schedule needs its weekday".to_owned(),
            )),
            (VerifyEvery::Weekly, Some(_), Some(_)) => Err(ApiError::BadRequest(
                "a weekly Verify schedule has no day of the month".to_owned(),
            )),
            (VerifyEvery::Monthly, None, Some(day @ 1..=31)) => Ok(Rule::Monthly(day)),
            (VerifyEvery::Monthly, None, Some(day)) => Err(ApiError::BadRequest(format!(
                "a monthly Verify schedule's day is 1 to 31, not {day}"
            ))),
            (VerifyEvery::Monthly, None, None) => Err(ApiError::BadRequest(
                "a monthly Verify schedule needs its day of the month".to_owned(),
            )),
            (VerifyEvery::Monthly, Some(_), _) => Err(ApiError::BadRequest(
                "a monthly Verify schedule has no weekday".to_owned(),
            )),
        }
    }

    /// What is stored, and kept in the history: the settings alone.
    pub fn stored(&self) -> Value {
        serde_json::to_value(Self {
            set_by: None,
            set_at: None,
            next_at: None,
            ..self.clone()
        })
        .expect("a schedule serialises")
    }
}

/// The instant `date` at `hour` is in `zone`: the first of two when the
/// clocks go back, an hour later when they skip it.
pub(crate) fn at<Z: TimeZone>(zone: &Z, date: NaiveDate, hour: u8) -> Option<DateTime<Utc>> {
    let time = NaiveTime::from_hms_opt(u32::from(hour), 0, 0)?;
    let local = date.and_time(time);
    match zone.from_local_datetime(&local) {
        LocalResult::Single(at) | LocalResult::Ambiguous(at, _) => Some(at.with_timezone(&Utc)),
        LocalResult::None => zone
            .from_local_datetime(&(local + chrono::Duration::hours(1)))
            .earliest()
            .map(|at| at.with_timezone(&Utc)),
    }
}

/// The latest time `rule` at `hour` fell due, in `zone`, at or before
/// `now`.
pub fn last_due<Z: TimeZone>(
    rule: Rule,
    hour: u8,
    zone: &Z,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(zone).date_naive();
    (0..=32).find_map(|back| {
        let date = today.checked_sub_days(Days::new(back))?;
        let due = at(zone, date, hour)?;
        (rule.falls_on(date) && due <= now).then_some(due)
    })
}

/// The next time `rule` at `hour` falls due, in `zone`, after `now`.
pub fn next_due<Z: TimeZone>(
    rule: Rule,
    hour: u8,
    zone: &Z,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(zone).date_naive();
    (0..=32).find_map(|ahead| {
        let date = today.checked_add_days(Days::new(ahead))?;
        let due = at(zone, date, hour)?;
        (rule.falls_on(date) && due > now).then_some(due)
    })
}

/// The time a schedule set at `set_at` is due for now, if it is: the latest
/// time it fell due, when that is at or after `set_at` and after `last`,
/// the later of the time its last scheduled run was for and the time that
/// run ended.
pub fn due<Z: TimeZone>(
    rule: Rule,
    hour: u8,
    zone: &Z,
    set_at: DateTime<Utc>,
    last: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let due = last_due(rule, hour, zone, now)?;
    (due >= set_at && last.is_none_or(|last| last < due)).then_some(due)
}

/// Look for what is due every [`LOOK_EVERY`], in the server's time zone,
/// for as long as the server runs.
pub fn start(state: AppState) {
    tokio::spawn(async move {
        let mut every = tokio::time::interval(LOOK_EVERY);
        every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            every.tick().await;
            if let Err(error) = run_due(&state, &chrono::Local, Utc::now()).await {
                tracing::error!(
                    error = &error as &dyn std::error::Error,
                    "couldn't start the scheduled Scans and verifies that are due"
                );
            }
        }
    });
}

/// What one run of [`run_due`] started.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Started {
    /// The Scans, by id.
    pub scans: Vec<i64>,
    /// The verifies' bulk jobs, by id.
    pub verifies: Vec<i64>,
}

/// Runs that couldn't start, by library, kind and the time they were for:
/// each is logged once, not every minute.
static REFUSED: Mutex<Option<HashSet<Refusal>>> = Mutex::new(None);

/// A library, the kind of run, and the time it was for.
type Refusal = (i64, &'static str, DateTime<Utc>);

fn first_refusal(library: i64, kind: &'static str, due: DateTime<Utc>) -> bool {
    REFUSED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_or_insert_default()
        .insert((library, kind, due))
}

/// Start the scheduled Scans and verifies due at `now` in `zone`, and
/// execute scheduled verifies planned but not executed (a restart between
/// the two). Each library's runs are looked at on their own: one that
/// fails is logged, once for the time it was for, and the rest go on.
pub async fn run_due<Z: TimeZone>(
    state: &AppState,
    zone: &Z,
    now: DateTime<Utc>,
) -> Result<Started, ApiError> {
    let mut started = Started::default();
    for id in sqlx::query_scalar!(
        "SELECT id FROM bulk_jobs WHERE scheduled_for IS NOT NULL AND state = 'planned'"
    )
    .fetch_all(&state.db)
    .await?
    {
        if let Err(error) = bulk::execute(state, id).await {
            tracing::warn!(
                bulk_job = id,
                error = &error as &dyn std::error::Error,
                "couldn't execute a scheduled verify"
            );
        }
    }
    let libraries = sqlx::query!(
        r#"SELECT l.id, l.scan_schedule, l.scan_schedule_set_by, l.scan_schedule_set_at,
                  l.verify_schedule, l.verify_schedule_set_by, l.verify_schedule_set_at,
                  (SELECT max(greatest(s.scheduled_for, s.finished_at)) FROM scans s
                   WHERE s.media_library_id = l.id AND s.scheduled_for IS NOT NULL)
                      AS last_scan,
                  EXISTS (SELECT 1 FROM scans s WHERE s.media_library_id = l.id
                                                  AND s.state = 'running') AS "scanning!",
                  (SELECT max(greatest(b.scheduled_for,
                                       (SELECT max(j.finished_at) FROM bulk_job_items i
                                        JOIN jobs j ON j.id = i.job_id
                                        WHERE i.bulk_job_id = b.id)))
                   FROM bulk_jobs b
                   WHERE b.media_library_id = l.id AND b.action = 'verify'
                     AND b.scheduled_for IS NOT NULL) AS last_verify,
                  EXISTS (SELECT 1 FROM bulk_jobs b
                          WHERE b.media_library_id = l.id AND b.action = 'verify'
                            AND (b.state IN ('surveying', 'planned', 'executing')
                                 OR EXISTS (SELECT 1 FROM bulk_job_items i JOIN jobs j ON j.id = i.job_id
                                            WHERE i.bulk_job_id = b.id
                                              AND j.state IN ('planned', 'queued', 'running'))))
                      AS "verifying!"
           FROM media_libraries l
           WHERE l.scan_schedule IS NOT NULL OR l.verify_schedule IS NOT NULL
           ORDER BY l.id"#
    )
    .fetch_all(&state.db)
    .await?;
    for library in libraries {
        if let (Some(schedule), Some(set_at)) =
            (library.scan_schedule, library.scan_schedule_set_at)
            && !library.scanning
        {
            let schedule: ScanSchedule = stored(schedule)?;
            if let Some(due) = due(
                schedule.rule()?,
                schedule.hour,
                zone,
                set_at,
                library.last_scan,
                now,
            ) {
                match scan(
                    state,
                    library.id,
                    &schedule,
                    library.scan_schedule_set_by,
                    due,
                )
                .await
                {
                    Ok(id) => started.scans.push(id),
                    Err(error) if first_refusal(library.id, "scan", due) => tracing::warn!(
                        library = library.id,
                        due = %due,
                        error = &error as &dyn std::error::Error,
                        "couldn't start a scheduled Scan; trying again each minute"
                    ),
                    Err(_) => {}
                }
            }
        }
        if let (Some(schedule), Some(set_at)) =
            (library.verify_schedule, library.verify_schedule_set_at)
            && !library.verifying
        {
            let schedule: VerifySchedule = stored(schedule)?;
            if let Some(due) = due(
                schedule.rule()?,
                schedule.hour,
                zone,
                set_at,
                library.last_verify,
                now,
            ) {
                match verify(state, library.id, library.verify_schedule_set_by, due).await {
                    Ok(id) => started.verifies.push(id),
                    Err(error) if first_refusal(library.id, "verify", due) => tracing::warn!(
                        library = library.id,
                        due = %due,
                        error = &error as &dyn std::error::Error,
                        "couldn't start a scheduled verify; trying again each minute"
                    ),
                    Err(_) => {}
                }
            }
        }
    }
    Ok(started)
}

fn stored<T: for<'de> Deserialize<'de>>(value: Value) -> Result<T, ApiError> {
    serde_json::from_value(value)
        .map_err(|error| ApiError::Internal(anyhow::anyhow!("a stored schedule: {error}")))
}

/// Start the library's scheduled Scan for `due`, as `set_by`.
async fn scan(
    state: &AppState,
    library_id: i64,
    schedule: &ScanSchedule,
    set_by: Option<i64>,
    due: DateTime<Utc>,
) -> Result<i64, ApiError> {
    // A Collection deleted since is none.
    let collection_id = match schedule.collection_id {
        Some(id) => {
            sqlx::query_scalar!("SELECT id FROM collections WHERE id = $1", id)
                .fetch_optional(&state.db)
                .await?
        }
        None => None,
    };
    let input = StartScan {
        collection_id,
        look_up: true,
    };
    let scan = scans::start_as(state, set_by, library_id, &input, Some(due)).await?;
    tracing::info!(scan = scan.id, library = library_id, due = %due, "started a scheduled Scan");
    Ok(scan.id)
}

/// Start the library's scheduled verify for `due`, as `set_by`: a bulk
/// verify of every Holding, executed once planned.
async fn verify(
    state: &AppState,
    library_id: i64,
    set_by: Option<i64>,
    due: DateTime<Utc>,
) -> Result<i64, ApiError> {
    let holding_ids = sqlx::query_scalar!(
        "SELECT id FROM holdings WHERE media_library_id = $1 ORDER BY id",
        library_id
    )
    .fetch_all(&state.db)
    .await?;
    if holding_ids.is_empty() {
        return Err(ApiError::Conflict(
            "the Media library has no Holdings to verify".to_owned(),
        ));
    }
    let input = NewBulkJob {
        action: BulkAction::Verify,
        holding_ids,
        left_behind: Default::default(),
        target_media_library_id: None,
    };
    let bulk = bulk::create_scheduled(state, library_id, &input, set_by, Some(due)).await?;
    tracing::info!(bulk_job = bulk.id, library = library_id, due = %due, "started a scheduled verify");
    Ok(bulk.id)
}

/// The library's schedules as stored, for a response: with who set them,
/// when, and when they next run (in the server's time zone).
pub fn shown(
    scan: Option<Value>,
    scan_set: (Option<i64>, Option<DateTime<Utc>>),
    verify: Option<Value>,
    verify_set: (Option<i64>, Option<DateTime<Utc>>),
) -> Result<(Option<ScanSchedule>, Option<VerifySchedule>), ApiError> {
    let now = Utc::now();
    let scan = scan
        .map(stored::<ScanSchedule>)
        .transpose()?
        .map(|schedule| {
            let next_at = schedule
                .rule()
                .ok()
                .and_then(|rule| next_due(rule, schedule.hour, &chrono::Local, now));
            ScanSchedule {
                set_by: scan_set.0,
                set_at: scan_set.1,
                next_at,
                ..schedule
            }
        });
    let verify = verify
        .map(stored::<VerifySchedule>)
        .transpose()?
        .map(|schedule| {
            let next_at = schedule
                .rule()
                .ok()
                .and_then(|rule| next_due(rule, schedule.hour, &chrono::Local, now));
            VerifySchedule {
                set_by: verify_set.0,
                set_at: verify_set.1,
                next_at,
                ..schedule
            }
        });
    Ok((scan, verify))
}

/// Store the library `id`'s schedules from a `PUT` (`None` keeps one as it
/// is, `Some(None)` clears it), in `tx`, which has it locked: who set one
/// and when change only when it does.
pub async fn save(
    tx: &mut PgConnection,
    id: i64,
    scan: Option<&Option<ScanSchedule>>,
    verify: Option<&Option<VerifySchedule>>,
    user_id: Option<i64>,
) -> Result<(), ApiError> {
    if let Some(scan) = scan {
        let stored = scan.as_ref().map(ScanSchedule::stored);
        sqlx::query!(
            "UPDATE media_libraries
             SET scan_schedule = $2,
                 scan_schedule_set_by = CASE WHEN scan_schedule IS NOT DISTINCT FROM $2
                                             THEN scan_schedule_set_by ELSE $3 END,
                 scan_schedule_set_at = CASE WHEN $2::jsonb IS NULL THEN NULL
                                             WHEN scan_schedule IS NOT DISTINCT FROM $2
                                             THEN scan_schedule_set_at ELSE now() END
             WHERE id = $1",
            id,
            stored,
            user_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    if let Some(verify) = verify {
        let stored = verify.as_ref().map(VerifySchedule::stored);
        sqlx::query!(
            "UPDATE media_libraries
             SET verify_schedule = $2,
                 verify_schedule_set_by = CASE WHEN verify_schedule IS NOT DISTINCT FROM $2
                                               THEN verify_schedule_set_by ELSE $3 END,
                 verify_schedule_set_at = CASE WHEN $2::jsonb IS NULL THEN NULL
                                               WHEN verify_schedule IS NOT DISTINCT FROM $2
                                               THEN verify_schedule_set_at ELSE now() END
             WHERE id = $1",
            id,
            stored,
            user_id,
        )
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

/// Check a `PUT`'s schedules, and that a Scan schedule's Collection exists.
pub async fn check(
    tx: &mut PgConnection,
    scan: Option<&Option<ScanSchedule>>,
    verify: Option<&Option<VerifySchedule>>,
) -> Result<(), ApiError> {
    if let Some(Some(scan)) = scan {
        scan.rule()?;
        if let Some(collection_id) = scan.collection_id
            && sqlx::query_scalar!("SELECT id FROM collections WHERE id = $1", collection_id)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        {
            return Err(ApiError::BadRequest(format!(
                "the Scan schedule's Collection {collection_id} doesn't exist"
            )));
        }
    }
    if let Some(Some(verify)) = verify {
        verify.rule()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use chrono::FixedOffset;

    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn a_daily_schedule_falls_due_at_its_hour() {
        let zone = Utc;
        assert_eq!(
            last_due(Rule::Daily, 3, &zone, utc("2026-11-26T02:59:00Z")),
            Some(utc("2026-11-25T03:00:00Z"))
        );
        assert_eq!(
            last_due(Rule::Daily, 3, &zone, utc("2026-11-26T03:00:00Z")),
            Some(utc("2026-11-26T03:00:00Z"))
        );
        assert_eq!(
            next_due(Rule::Daily, 3, &zone, utc("2026-11-26T03:00:00Z")),
            Some(utc("2026-11-27T03:00:00Z"))
        );
    }

    #[test]
    fn the_hour_is_the_servers_own() {
        // 03:00 at UTC+2 is 01:00 UTC.
        let zone = FixedOffset::east_opt(2 * 3600).unwrap();
        assert_eq!(
            last_due(Rule::Daily, 3, &zone, utc("2026-11-26T01:30:00Z")),
            Some(utc("2026-11-26T01:00:00Z"))
        );
    }

    #[test]
    fn weekly_and_monthly_schedules_fall_due_on_their_days() {
        let zone = Utc;
        // 2026-11-26 is a Thursday.
        assert_eq!(
            last_due(
                Rule::Weekly(Day::Mon),
                3,
                &zone,
                utc("2026-11-26T12:00:00Z")
            ),
            Some(utc("2026-11-23T03:00:00Z"))
        );
        assert_eq!(
            next_due(
                Rule::Weekly(Day::Thu),
                3,
                &zone,
                utc("2026-11-26T12:00:00Z")
            ),
            Some(utc("2026-12-03T03:00:00Z"))
        );
        assert_eq!(
            last_due(Rule::Monthly(1), 3, &zone, utc("2026-11-26T12:00:00Z")),
            Some(utc("2026-11-01T03:00:00Z"))
        );
        // The 31st: November has 30 days, so its last.
        assert_eq!(
            next_due(Rule::Monthly(31), 3, &zone, utc("2026-11-26T12:00:00Z")),
            Some(utc("2026-11-30T03:00:00Z"))
        );
        assert_eq!(
            next_due(Rule::Monthly(31), 3, &zone, utc("2026-12-01T12:00:00Z")),
            Some(utc("2026-12-31T03:00:00Z"))
        );
        assert_eq!(
            last_due(Rule::Monthly(30), 3, &zone, utc("2027-03-01T12:00:00Z")),
            Some(utc("2027-02-28T03:00:00Z"))
        );
    }

    #[test]
    fn a_schedule_is_due_once_for_each_time_and_never_before_it_was_set() {
        let zone = Utc;
        let set = utc("2026-11-20T12:00:00Z");
        let now = utc("2026-11-26T03:00:30Z");
        // Never run: today's time.
        assert_eq!(
            due(Rule::Daily, 3, &zone, set, None, now),
            Some(utc("2026-11-26T03:00:00Z"))
        );
        // Run for it already.
        assert_eq!(
            due(
                Rule::Daily,
                3,
                &zone,
                set,
                Some(utc("2026-11-26T03:00:00Z")),
                now
            ),
            None
        );
        // Last run three days ago, the Agent offline since: one run now,
        // for the latest time, not one for each missed.
        assert_eq!(
            due(
                Rule::Daily,
                3,
                &zone,
                set,
                Some(utc("2026-11-23T03:00:00Z")),
                now
            ),
            Some(utc("2026-11-26T03:00:00Z"))
        );
        // Set after today's time: not until tomorrow's.
        let late = utc("2026-11-26T03:00:10Z");
        assert_eq!(due(Rule::Daily, 3, &zone, late, None, now), None);
        assert_eq!(
            due(
                Rule::Daily,
                3,
                &zone,
                late,
                None,
                utc("2026-11-27T03:00:00Z")
            ),
            Some(utc("2026-11-27T03:00:00Z"))
        );
    }

    #[test]
    fn schedules_are_checked() {
        let scan = |every, weekday, hour| ScanSchedule {
            every,
            weekday,
            hour,
            collection_id: None,
            set_by: None,
            set_at: None,
            next_at: None,
        };
        assert_eq!(scan(ScanEvery::Daily, None, 3).rule().unwrap(), Rule::Daily);
        assert!(
            scan(ScanEvery::Daily, Some(Weekday::Monday), 3)
                .rule()
                .is_err()
        );
        assert!(scan(ScanEvery::Weekly, None, 3).rule().is_err());
        assert!(scan(ScanEvery::Daily, None, 24).rule().is_err());
        let verify = |every, weekday, day| VerifySchedule {
            every,
            weekday,
            day,
            hour: 3,
            set_by: None,
            set_at: None,
            next_at: None,
        };
        assert_eq!(
            verify(VerifyEvery::Monthly, None, Some(31)).rule().unwrap(),
            Rule::Monthly(31)
        );
        assert!(verify(VerifyEvery::Monthly, None, Some(0)).rule().is_err());
        assert!(verify(VerifyEvery::Monthly, None, None).rule().is_err());
        assert!(
            verify(VerifyEvery::Weekly, Some(Weekday::Sunday), Some(1))
                .rule()
                .is_err()
        );
        assert_eq!(
            verify(VerifyEvery::Weekly, Some(Weekday::Sunday), None)
                .rule()
                .unwrap(),
            Rule::Weekly(Day::Sun)
        );
        // Stored without who and when.
        let mut shown = scan(ScanEvery::Daily, None, 3);
        shown.set_by = Some(1);
        assert_eq!(
            shown.stored(),
            serde_json::json!({"every": "daily", "hour": 3, "collection_id": null})
        );
    }
}
