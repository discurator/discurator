//! Drives: the optical drives on each Agent, as the Agents report them.
//!
//! An Agent sends a `status` with every Drive it has when it connects and
//! whenever that changes ([`report`]). The server recognises a Drive it has
//! seen before by its [`identity`] and updates it; one the report leaves out
//! is marked absent rather than deleted, because Rips reference the Drive
//! they were made in ([`crate::rips`]).
//!
//! Each report also looks the Drive's read offset up in the AccurateRip drive
//! offset list (`crate::drive_offsets`). People can override it per Drive;
//! the override is stored beside the looked-up value, and [`Drive::offset`]
//! is the override when there is one.
//!
//! **Reading** (#350). A Drive has read settings: the speed the Agent asks
//! it for before every pass, and what makes a pass slow enough to ask
//! again. Its Rips' reports carry the rates the Agent measured where the disc
//! was clean (`rip_read_rates`), and [`read_rates`] makes them the Drive's
//! usual rate in each band of the disc. Both go to the Agent with every
//! `start_rip` ([`reading`]).
//!
//! **Features** (#815, ADR 0019). The native engine detects a Drive's
//! accurate stream, C2 pointers, cache and overread, and its Agent sends
//! them as `drive_features` ([`features_reported`]). The latest are kept
//! (`drive_features`) and shown with the Drive ([`DetectedFeatures`]). A
//! User may override two of them ([`DriveCache`], [`C2Mode`]). Both go to
//! the Agent with every `start_rip`, so it detects only when it must.

use chrono::{DateTime, Utc};
use discurator_protocol::{
    C2Features, C2Setting, CacheFeatures, CacheSetting, DriveFeatures, DriveReport, DriveTarget,
    Overread, Reading, Tray, UsualRate,
};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Json};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;

use crate::{drive_offsets::OffsetList, error::ApiError};

/// The largest read offset, either way, in samples: ten sectors, more than
/// any drive in the AccurateRip list has.
pub const OFFSET_MAX: i32 = 10_000;

/// The largest cache a Drive can be set to, in KiB: 1 GiB.
pub const CACHE_KIB_MAX: u32 = 1024 * 1024;

/// The longest name a Drive can have, in characters.
pub const NAME_MAX_CHARS: usize = 100;

/// The fastest read speed a Drive can be asked for, in times 1×: Linux's
/// 0xFFFF kB/s over 177.
pub const SPEED_MAX_TIMES: u16 = 370;

/// The size of the bands a Drive's usual rate is worked out in: 22,500
/// sectors, five minutes of audio. A drive in CAV reads about a seventh
/// faster at the end of the first band than at its start, and less so in
/// the later ones.
pub const BAND_SECTORS: i32 = 22_500;

/// How many of a Drive's Rips its usual rates come from: its latest ones
/// that measured any, so a drive that ages or a firmware update shows.
pub const HISTORY_RIPS: i64 = 20;

/// How many Rips must have measured a band before its median is the
/// Drive's usual rate there. One slow Rip in three can't drag the median
/// down; fewer is no history to go by, and the lower limit judges instead.
pub const USUAL_MIN_RIPS: i64 = 3;

/// One optical drive on an Agent.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct Drive {
    pub id: i64,
    /// The Agent it is on.
    pub agent_id: i64,
    /// What Users call it, if they named it.
    #[schema(example = "Top bay")]
    pub name: Option<String>,
    /// Where the Agent opens it, as of its latest report that had it. It can
    /// change when the machine restarts.
    #[schema(example = "/dev/sr0")]
    pub device: String,
    /// The vendor, as the drive reports it.
    #[schema(example = "HL-DT-ST")]
    pub vendor: String,
    /// The model, as the drive reports it.
    #[schema(example = "BD-RE BH16NS40")]
    pub model: String,
    /// Its serial number, if it reports one.
    pub serial: Option<String>,
    /// Where it is attached, stable across restarts, if the Agent knows.
    #[schema(example = "pci-0000:00:17.0-ata-2")]
    pub port: Option<String>,
    /// Whether the Agent's latest report had it. An absent Drive is kept,
    /// with what was last known about it.
    pub present: bool,
    /// The read offset to rip with, in samples: `offset_override` if set,
    /// otherwise `looked_up_offset`. `null` when neither is known.
    #[schema(example = 6)]
    pub offset: Option<i32>,
    /// Where `offset` comes from.
    pub offset_source: OffsetSource,
    /// The offset the AccurateRip drive offset list has for its vendor and
    /// model, if it lists one.
    #[schema(example = 6)]
    pub looked_up_offset: Option<i32>,
    /// The offset set by hand, which wins over the looked-up one.
    pub offset_override: Option<i32>,
    /// The read speed the Agent asks it for before every pass: `max`
    /// (MMC's maximum, the default), `drive` (the fastest its capabilities
    /// say), `full` (0xFFD2 kB/s, Linux's -1), `none` (ask nothing), or
    /// times 1× from 1 to 370.
    #[schema(example = "max")]
    pub read_speed: String,
    /// A pass whose clean reading is under this percent of the Drive's usual
    /// rate there is slow, and the Agent asks the drive for its speed again.
    /// `null` doesn't go by the history.
    #[schema(example = 70)]
    pub slow_below_percent: Option<i16>,
    /// Where the Drive has no usual rate yet (see `GET
    /// /api/drives/{id}/read-rates`), a pass is slow under this many times
    /// 1× at the start of the disc, and proportionally more further out.
    /// `null` finds nothing slow there: for a Drive that is just slow.
    #[schema(example = 4.0)]
    pub slow_below_times: Option<f64>,
    /// When an Agent first reported it.
    pub first_seen_at: DateTime<Utc>,
    /// When an Agent's report last had it.
    pub last_seen_at: DateTime<Utc>,
    /// Its tray, as its Agent last said (#438): `unknown` when the drive
    /// can't tell, or the Agent is too old to say.
    pub tray: DriveTray,
    /// What the native engine last detected about it (#815); `null` until
    /// its first native Rip, or its first Detect again.
    pub features: Option<DetectedFeatures>,
    /// How the Agent treats its cache: as detected (the default), as none,
    /// or as a size set by hand.
    pub cache: DriveCache,
    /// Whether the Agent uses its C2 pointers: as detected (the default),
    /// or never.
    pub c2: C2Mode,
}

/// What the native engine detected about a Drive, and when (#815).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct DetectedFeatures {
    /// When the Agent sent them.
    pub detected_at: DateTime<Utc>,
    /// The engine, and its version: `native` and `discurator-drive`'s.
    #[schema(example = "native")]
    pub engine: String,
    #[schema(example = "1.6.0")]
    pub engine_version: String,
    /// The drive as it said when it was detected: its vendor, model,
    /// firmware and serial number.
    #[schema(example = "ASUS")]
    pub vendor: String,
    #[schema(example = "BC-12D2HT")]
    pub model: String,
    #[schema(example = "3.00")]
    pub firmware: String,
    pub serial: Option<String>,
    /// The capabilities page's "CD-DA stream is accurate" bit: the engine
    /// corrects no jitter, so it relies on it.
    pub accurate_stream: Option<bool>,
    pub c2: Option<C2Features>,
    pub cache: Option<CacheFeatures>,
    /// Whether it reads into the lead-in and lead-out (#821).
    pub overread: Option<Overread>,
}

impl DetectedFeatures {
    fn of(features: DriveFeatures, detected_at: DateTime<Utc>) -> Self {
        Self {
            detected_at,
            engine: features.engine,
            engine_version: features.engine_version,
            vendor: features.vendor,
            model: features.model,
            firmware: features.firmware,
            serial: features.serial,
            accurate_stream: features.accurate_stream,
            c2: features.c2,
            cache: features.cache,
            overread: features.overread,
        }
    }
}

/// How the Agent treats a Drive's cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub struct DriveCache {
    pub mode: CacheMode,
    /// With `size`: the cache, in KiB, from 1 to 1048576. The Agent defeats
    /// it by reading elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schema(example = 4096)]
    pub kib: Option<u32>,
}

impl DriveCache {
    /// As the Agent takes it.
    fn setting(self) -> CacheSetting {
        match (self.mode, self.kib) {
            (CacheMode::None, _) => CacheSetting::None,
            (CacheMode::Size, Some(kib)) => CacheSetting::Size { kib },
            _ => CacheSetting::Detect,
        }
    }
}

/// How a Drive's cache is treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum CacheMode {
    /// As the engine detected it: the default.
    Detect,
    /// It doesn't cache: nothing is defeated.
    None,
    /// It caches `kib`.
    Size,
}

/// Whether a Drive's C2 pointers are used.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum C2Mode {
    /// As the engine detected them: the default.
    Detect,
    /// Never asked for.
    Off,
}

impl C2Mode {
    fn setting(self) -> C2Setting {
        match self {
            Self::Detect => C2Setting::Detect,
            Self::Off => C2Setting::Off,
        }
    }

    fn stored(self) -> &'static str {
        match self {
            Self::Detect => "detect",
            Self::Off => "off",
        }
    }
}

/// A Drive's tray.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum DriveTray {
    Open,
    Closed,
    Unknown,
}

/// A tray as stored (`drives.tray`): unknown is no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, sqlx::Type)]
#[sqlx(type_name = "drive_tray", rename_all = "lowercase")]
enum StoredTray {
    Open,
    Closed,
}

impl StoredTray {
    /// As the Agent said it: `None` (an older Agent) is unknown.
    fn of(tray: Option<Tray>) -> Option<Self> {
        match tray? {
            Tray::Open => Some(Self::Open),
            Tray::Closed => Some(Self::Closed),
            Tray::Unknown => None,
        }
    }
}

impl From<Option<StoredTray>> for DriveTray {
    fn from(tray: Option<StoredTray>) -> Self {
        match tray {
            Some(StoredTray::Open) => Self::Open,
            Some(StoredTray::Closed) => Self::Closed,
            None => Self::Unknown,
        }
    }
}

/// Where a Drive's read offset comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OffsetSource {
    /// Set by hand on the Drive.
    Overridden,
    /// From the AccurateRip drive offset list.
    LookedUp,
    /// Neither: it must be set by hand before the Drive can rip accurately.
    Unknown,
}

impl Drive {
    /// What a command for this Drive names it by.
    pub fn target(&self) -> DriveTarget {
        DriveTarget::new(&self.device)
    }
}

struct Record {
    id: i64,
    agent_id: i64,
    name: Option<String>,
    device: String,
    vendor: String,
    model: String,
    serial: Option<String>,
    port: Option<String>,
    present: bool,
    looked_up_offset: Option<i32>,
    offset_override: Option<i32>,
    read_speed: String,
    slow_below_percent: Option<i16>,
    slow_below_times: Option<f64>,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
    tray: Option<StoredTray>,
    cache_setting: String,
    cache_kib: Option<i32>,
    c2_setting: String,
    features: Option<Json<DriveFeatures>>,
    detected_at: Option<DateTime<Utc>>,
}

impl From<Record> for Drive {
    fn from(record: Record) -> Self {
        let (offset, offset_source) = match (record.offset_override, record.looked_up_offset) {
            (Some(offset), _) => (Some(offset), OffsetSource::Overridden),
            (None, Some(offset)) => (Some(offset), OffsetSource::LookedUp),
            (None, None) => (None, OffsetSource::Unknown),
        };
        Self {
            id: record.id,
            agent_id: record.agent_id,
            name: record.name,
            device: record.device,
            vendor: record.vendor,
            model: record.model,
            serial: record.serial,
            port: record.port,
            present: record.present,
            offset,
            offset_source,
            looked_up_offset: record.looked_up_offset,
            offset_override: record.offset_override,
            read_speed: record.read_speed,
            slow_below_percent: record.slow_below_percent,
            slow_below_times: record.slow_below_times,
            first_seen_at: record.first_seen_at,
            last_seen_at: record.last_seen_at,
            tray: record.tray.into(),
            features: record
                .features
                .zip(record.detected_at)
                .map(|(Json(features), at)| DetectedFeatures::of(features, at)),
            cache: DriveCache {
                mode: match record.cache_setting.as_str() {
                    "none" => CacheMode::None,
                    "size" => CacheMode::Size,
                    _ => CacheMode::Detect,
                },
                kib: record.cache_kib.and_then(|kib| u32::try_from(kib).ok()),
            },
            c2: if record.c2_setting == "off" {
                C2Mode::Off
            } else {
                C2Mode::Detect
            },
        }
    }
}

/// What recognises a reported Drive (trimmed, with blank fields as none) in
/// the Agent's next report, among the Agent's Drives.
///
/// The device path (`/dev/sr0`) can't: Linux numbers drives in the order
/// it finds them, which can change at every boot. So it is the drive's
/// vendor and model with, in order of preference:
///
/// 1. its serial number, which follows the drive wherever it is plugged in
///    (vendor and model too, because serials are only unique per vendor);
/// 2. without one, its port, which stays the same across boots while the
///    drive is plugged in the same place, and so also tells two drives of
///    the same model apart;
/// 3. without either, the device path, as the best there is.
///
/// The vendor and model being part of it means a different drive in the
/// same port is a different Drive. A drive moved to another port without a
/// serial number becomes a new Drive, and the old one is absent.
pub fn identity(drive: &DriveReport) -> String {
    let (kind, value) = match (&drive.serial, &drive.port) {
        (Some(serial), _) => ("serial", serial),
        (None, Some(port)) => ("port", port),
        (None, None) => ("device", &drive.device),
    };
    serde_json::to_string(&[kind, &drive.vendor, &drive.model, value])
        .expect("strings always serialise")
}

/// The Drives of the Agent `agent_id`, present ones first, by device; `None`
/// if there is no such Agent.
pub async fn list(db: &PgPool, agent_id: i64) -> Result<Option<Vec<Drive>>, sqlx::Error> {
    let exists = sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT FROM agents WHERE id = $1) AS "exists!""#,
        agent_id,
    )
    .fetch_one(db)
    .await?;
    if !exists {
        return Ok(None);
    }
    let records = sqlx::query_as!(
        Record,
        r#"
        SELECT d.id, d.agent_id, d.name, d.device, d.vendor, d.model, d.serial, d.port,
               d.present, d.looked_up_offset, d.offset_override, d.read_speed,
               d.slow_below_percent, d.slow_below_times, d.first_seen_at, d.last_seen_at,
               d.tray AS "tray: StoredTray", d.cache_setting, d.cache_kib, d.c2_setting,
               f.features AS "features?: Json<DriveFeatures>",
               f.detected_at AS "detected_at?"
        FROM drives d LEFT JOIN drive_features f ON f.drive_id = d.id
        WHERE d.agent_id = $1
        ORDER BY d.present DESC, d.device, d.id
        "#,
        agent_id,
    )
    .fetch_all(db)
    .await?;
    Ok(Some(records.into_iter().map(Drive::from).collect()))
}

pub async fn get(db: &PgPool, id: i64) -> Result<Option<Drive>, sqlx::Error> {
    sqlx::query_as!(
        Record,
        r#"
        SELECT d.id, d.agent_id, d.name, d.device, d.vendor, d.model, d.serial, d.port,
               d.present, d.looked_up_offset, d.offset_override, d.read_speed,
               d.slow_below_percent, d.slow_below_times, d.first_seen_at, d.last_seen_at,
               d.tray AS "tray: StoredTray", d.cache_setting, d.cache_kib, d.c2_setting,
               f.features AS "features?: Json<DriveFeatures>",
               f.detected_at AS "detected_at?"
        FROM drives d LEFT JOIN drive_features f ON f.drive_id = d.id
        WHERE d.id = $1
        "#,
        id,
    )
    .fetch_optional(db)
    .await
    .map(|record| record.map(Drive::from))
}

/// Store the tray of the Agent `agent_id`'s Drive at `device`, as a disc
/// report says it (#438): the Drive's id when it changed, for its event.
pub async fn tray_reported(
    db: &PgPool,
    agent_id: i64,
    device: &str,
    tray: Option<Tray>,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"
        UPDATE drives SET tray = $3
        WHERE agent_id = $1 AND device = $2 AND present AND tray IS DISTINCT FROM $3
        RETURNING id
        "#,
        agent_id,
        device,
        StoredTray::of(tray) as Option<StoredTray>,
    )
    .fetch_optional(db)
    .await
}

/// Store what the Agent `agent_id` reported having: update the Drives it
/// had already, add the new ones, and mark the ones it left out absent.
/// Returns the ids of every Drive that was in the report or became absent.
pub async fn report(
    db: &PgPool,
    offsets: &OffsetList,
    agent_id: i64,
    drives: &[DriveReport],
) -> Result<Vec<i64>, sqlx::Error> {
    let drives: Vec<_> = drives.iter().map(clean).collect();
    let identities: Vec<_> = drives.iter().map(identity).collect();
    let mut transaction = db.begin().await?;
    let mut seen = Vec::with_capacity(drives.len());
    for (drive, key) in drives.iter().zip(&identities) {
        let key = if identities.iter().filter(|other| *other == key).count() > 1 {
            // Two drives claiming the same serial, as some USB enclosures
            // do: tell them apart by where they are instead. Both of them,
            // so that the order of the report doesn't decide which keeps
            // the serial's Drive.
            tracing::warn!(
                agent = agent_id,
                device = drive.device,
                "two Drives have the same identity; using the device path"
            );
            identity_by_device(drive)
        } else {
            key.clone()
        };
        let looked_up = looked_up(offsets, &drive.vendor, &drive.model);
        let id = sqlx::query_scalar!(
            r#"
            INSERT INTO drives (agent_id, identity, device, vendor, model, serial, port,
                                looked_up_offset)
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT (agent_id, identity) DO UPDATE SET
                device = excluded.device,
                vendor = excluded.vendor,
                model = excluded.model,
                serial = excluded.serial,
                port = excluded.port,
                looked_up_offset = excluded.looked_up_offset,
                present = true,
                last_seen_at = now()
            RETURNING id
            "#,
            agent_id,
            key,
            drive.device,
            drive.vendor,
            drive.model,
            drive.serial,
            drive.port,
            looked_up,
        )
        .fetch_one(&mut *transaction)
        .await?;
        seen.push(id);
    }
    let absent = sqlx::query_scalar!(
        r#"
        UPDATE drives SET present = false
        WHERE agent_id = $1 AND present AND NOT (id = ANY($2))
        RETURNING id
        "#,
        agent_id,
        &seen,
    )
    .fetch_all(&mut *transaction)
    .await?;
    transaction.commit().await?;
    seen.extend(absent);
    Ok(seen)
}

/// The read offset `offsets` gives the model `vendor` `model`: `None` when
/// it isn't listed, is purged, or is out of range.
fn looked_up(offsets: &OffsetList, vendor: &str, model: &str) -> Option<i32> {
    offsets
        .lookup(vendor, model)
        .and_then(|listed| listed.offset())
        .filter(|offset| offset.abs() <= OFFSET_MAX)
}

/// Look every Drive's read offset up again in `offsets`, as its Agent's
/// next report would, after the list changed (#431): present and absent
/// Drives alike. Overrides stay, and still win. Returns each Drive whose
/// looked-up offset changed, as `(drive id, Agent id)`.
pub async fn look_up_again(
    db: &PgPool,
    offsets: &OffsetList,
) -> Result<Vec<(i64, i64)>, sqlx::Error> {
    let drives = sqlx::query!("SELECT id, agent_id, vendor, model, looked_up_offset FROM drives")
        .fetch_all(db)
        .await?;
    let changed: Vec<_> = drives
        .into_iter()
        .filter_map(|drive| {
            let offset = looked_up(offsets, &drive.vendor, &drive.model);
            (offset != drive.looked_up_offset).then_some((drive.id, drive.agent_id, offset))
        })
        .collect();
    if changed.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i64> = changed.iter().map(|(id, ..)| *id).collect();
    let offsets: Vec<Option<i32>> = changed.iter().map(|(.., offset)| *offset).collect();
    sqlx::query!(
        r#"
        UPDATE drives SET looked_up_offset = changed.looked_up
        FROM unnest($1::bigint[], $2::int[]) AS changed (id, looked_up)
        WHERE drives.id = changed.id
        "#,
        &ids,
        &offsets as &[Option<i32>],
    )
    .execute(db)
    .await?;
    Ok(changed
        .into_iter()
        .map(|(id, agent_id, _)| (id, agent_id))
        .collect())
}

/// The last-resort [`identity`], by device path.
fn identity_by_device(drive: &DriveReport) -> String {
    identity(&DriveReport {
        serial: None,
        port: None,
        ..drive.clone()
    })
}

/// What to change about a Drive; `None` leaves a field as it is, and
/// `Some(None)` clears it.
#[derive(Default)]
pub struct DriveChanges {
    pub name: Option<Option<String>>,
    pub offset_override: Option<Option<i32>>,
    pub read_speed: Option<String>,
    pub slow_below_percent: Option<Option<i16>>,
    pub slow_below_times: Option<Option<f64>>,
    pub cache: Option<DriveCache>,
    pub c2: Option<C2Mode>,
}

/// Apply `changes` to the Drive `id`, if it exists. `BadRequest` for a name
/// or offset out of bounds.
pub async fn update(
    db: &PgPool,
    id: i64,
    changes: DriveChanges,
) -> Result<Option<Drive>, ApiError> {
    let name = changes
        .name
        .map(|name| name.as_deref().map(normalise_name).transpose())
        .transpose()?
        .map(Option::flatten);
    if let Some(Some(offset)) = changes.offset_override
        && offset.abs() > OFFSET_MAX
    {
        return Err(ApiError::BadRequest(format!(
            "the read offset must be between -{OFFSET_MAX} and {OFFSET_MAX} samples"
        )));
    }
    let read_speed = changes
        .read_speed
        .as_deref()
        .map(normalise_speed)
        .transpose()?;
    if let Some(Some(percent)) = changes.slow_below_percent
        && !(1..=100).contains(&percent)
    {
        return Err(ApiError::BadRequest(
            "the percent of the usual rate must be from 1 to 100".to_owned(),
        ));
    }
    if let Some(Some(times)) = changes.slow_below_times
        && !(times.is_finite() && times > 0.0 && times <= f64::from(SPEED_MAX_TIMES))
    {
        return Err(ApiError::BadRequest(format!(
            "the lower limit must be above 0 and at most {SPEED_MAX_TIMES} times 1x"
        )));
    }
    let cache = changes.cache.map(check_cache).transpose()?;
    let updated = sqlx::query_scalar!(
        r#"
        UPDATE drives SET
            name = CASE WHEN $2 THEN $3 ELSE name END,
            offset_override = CASE WHEN $4 THEN $5 ELSE offset_override END,
            read_speed = COALESCE($6, read_speed),
            slow_below_percent = CASE WHEN $7 THEN $8 ELSE slow_below_percent END,
            slow_below_times = CASE WHEN $9 THEN $10 ELSE slow_below_times END,
            cache_setting = COALESCE($11, cache_setting),
            cache_kib = CASE WHEN $11 IS NULL THEN cache_kib ELSE $12 END,
            c2_setting = COALESCE($13, c2_setting)
        WHERE id = $1
        RETURNING id
        "#,
        id,
        name.is_some(),
        name.flatten(),
        changes.offset_override.is_some(),
        changes.offset_override.flatten(),
        read_speed,
        changes.slow_below_percent.is_some(),
        changes.slow_below_percent.flatten(),
        changes.slow_below_times.is_some(),
        changes.slow_below_times.flatten(),
        cache.map(|(mode, _)| mode),
        cache.and_then(|(_, kib)| kib),
        changes.c2.map(C2Mode::stored),
    )
    .fetch_optional(db)
    .await?;
    match updated {
        Some(id) => Ok(get(db, id).await?),
        None => Ok(None),
    }
}

/// A cache setting as stored: its mode, and its size with `size`.
/// `BadRequest` for a size out of bounds, or one given with another mode.
fn check_cache(cache: DriveCache) -> Result<(&'static str, Option<i32>), ApiError> {
    match (cache.mode, cache.kib) {
        (CacheMode::Detect, None) => Ok(("detect", None)),
        (CacheMode::None, None) => Ok(("none", None)),
        (CacheMode::Size, Some(kib)) if (1..=CACHE_KIB_MAX).contains(&kib) => {
            Ok(("size", Some(kib as i32)))
        }
        (CacheMode::Size, _) => Err(ApiError::BadRequest(format!(
            "a cache size must be from 1 to {CACHE_KIB_MAX} KiB"
        ))),
        (_, Some(_)) => Err(ApiError::BadRequest(
            "only a cache of mode size has a size".to_owned(),
        )),
    }
}

/// Keep what the Agent `agent_id` detected about its Drive (#815): the
/// Drive's id, or `None` when it has no present Drive at that device.
pub async fn features_reported(
    db: &PgPool,
    agent_id: i64,
    features: &DriveFeatures,
) -> Result<Option<i64>, sqlx::Error> {
    sqlx::query_scalar!(
        r#"
        INSERT INTO drive_features (drive_id, features)
        SELECT id, $3 FROM drives WHERE agent_id = $1 AND device = $2 AND present
        ON CONFLICT (drive_id) DO UPDATE SET
            features = excluded.features,
            detected_at = now()
        RETURNING drive_id
        "#,
        agent_id,
        features.drive.device,
        Json(features) as _,
    )
    .fetch_optional(db)
    .await
}

/// A read speed as the Agent's `disc::Speed` reads it, in its own spelling:
/// `none`, `full`, `max`, `drive`, or a whole number of times 1× from 1 to
/// [`SPEED_MAX_TIMES`] (with or without an `x`). `BadRequest` for anything
/// else.
pub fn normalise_speed(text: &str) -> Result<String, ApiError> {
    let text = text.trim().to_ascii_lowercase();
    if ["none", "full", "max", "drive"].contains(&text.as_str()) {
        return Ok(text);
    }
    text.strip_suffix('x')
        .unwrap_or(&text)
        .parse::<u16>()
        .ok()
        .filter(|times| (1..=SPEED_MAX_TIMES).contains(times))
        .map(|times| times.to_string())
        .ok_or_else(|| {
            ApiError::BadRequest(format!(
                "the read speed must be none, full, max, drive or a speed from 1 to \
                 {SPEED_MAX_TIMES} (times 1x)"
            ))
        })
}

/// A Drive's history of read rates, by band of the disc.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct ReadRates {
    /// How many Rips the bands come from: the Drive's latest ones that
    /// measured any, at most 20.
    pub rips: i64,
    /// How many of them a band needs before its median is the Drive's usual
    /// rate there: 3.
    pub min_rips: i64,
    /// The bands any of them measured, in order.
    pub bands: Vec<RateBand>,
}

/// What a Drive's recent Rips measured in a band of the disc.
#[derive(Debug, Clone, PartialEq, Serialize, ToSchema)]
pub struct RateBand {
    /// Its first sector, as the drive numbers them (0 where the program
    /// area starts).
    pub start_sector: i32,
    /// The sector after its last: a band is five minutes of audio, 22,500
    /// sectors.
    pub end_sector: i32,
    /// The median of the stretches' rates, in times 1×.
    #[schema(example = 7.2)]
    pub times: f64,
    /// How many Rips measured it.
    pub rips: i64,
    /// How many stretches of clean reading they measured in it.
    pub stretches: i64,
    /// Whether enough Rips measured it (`min_rips`) for `times` to be the
    /// Drive's usual rate there, which the Agent judges a pass by.
    pub usual: bool,
}

impl ReadRates {
    /// The Drive's usual rates, for the Agent: the bands enough Rips
    /// measured.
    pub fn usual(&self) -> Vec<UsualRate> {
        self.bands
            .iter()
            .filter(|band| band.usual)
            .map(|band| UsualRate {
                start: band.start_sector as u32,
                end: band.end_sector as u32,
                times: band.times,
            })
            .collect()
    }
}

/// The Drive `drive_id`'s history of read rates, from its latest
/// [`HISTORY_RIPS`] Rips that measured any, by band of [`BAND_SECTORS`]:
/// each band's median rate, and whether [`USUAL_MIN_RIPS`] measured it.
pub async fn read_rates(db: &mut PgConnection, drive_id: i64) -> Result<ReadRates, sqlx::Error> {
    let rows = sqlx::query!(
        r#"
        WITH recent AS (
            SELECT r.id FROM rips r
            WHERE r.drive_id = $1
              AND EXISTS (SELECT FROM rip_read_rates x WHERE x.rip_id = r.id)
            ORDER BY r.ripped_at DESC, r.id DESC
            LIMIT $2
        )
        SELECT x.start_sector / $3 AS "band!",
               percentile_cont(0.5) WITHIN GROUP
                   (ORDER BY x.sectors * 1000.0::float8 / x.took_ms / 75) AS "times!",
               count(DISTINCT x.rip_id) AS "rips!",
               count(*) AS "stretches!",
               (SELECT count(*) FROM recent) AS "recent!"
        FROM rip_read_rates x JOIN recent ON recent.id = x.rip_id
        GROUP BY 1
        ORDER BY 1
        "#,
        drive_id,
        HISTORY_RIPS,
        BAND_SECTORS,
    )
    .fetch_all(db)
    .await?;
    Ok(ReadRates {
        rips: rows.first().map_or(0, |row| row.recent),
        min_rips: USUAL_MIN_RIPS,
        bands: rows
            .into_iter()
            .map(|row| RateBand {
                start_sector: row.band * BAND_SECTORS,
                end_sector: (row.band + 1) * BAND_SECTORS,
                times: row.times,
                rips: row.rips,
                stretches: row.stretches,
                usual: row.rips >= USUAL_MIN_RIPS,
            })
            .collect(),
    })
}

/// What the Agent is to read the Drive `drive` with: its read settings and
/// its usual rates (`StartRip::reading`).
pub async fn reading(db: &mut PgConnection, drive: &Drive) -> Result<Reading, sqlx::Error> {
    let rates = read_rates(db, drive.id).await?;
    Ok(Reading {
        speed: drive.read_speed.clone(),
        slow_below_percent: drive
            .slow_below_percent
            .and_then(|percent| u8::try_from(percent).ok()),
        slow_below_times: drive.slow_below_times,
        usual: rates.usual(),
        features: drive.features.clone().map(|features| {
            Box::new(DriveFeatures {
                drive: drive.target(),
                engine: features.engine,
                engine_version: features.engine_version,
                vendor: features.vendor,
                model: features.model,
                firmware: features.firmware,
                serial: features.serial,
                accurate_stream: features.accurate_stream,
                c2: features.c2,
                cache: features.cache,
                overread: features.overread,
            })
        }),
        cache: Some(drive.cache.setting()),
        c2: Some(drive.c2.setting()),
    })
}

/// A Drive's name, normalised to NFC and trimmed; `None` when that leaves
/// nothing. `BadRequest` when it is too long or holds control characters.
fn normalise_name(name: &str) -> Result<Option<String>, ApiError> {
    let name: String = name.nfc().collect();
    let name = name.trim();
    if name.chars().count() > NAME_MAX_CHARS {
        return Err(ApiError::BadRequest(format!(
            "the Drive's name is longer than {NAME_MAX_CHARS} characters"
        )));
    }
    if name.chars().any(char::is_control) {
        return Err(ApiError::BadRequest(
            "the Drive's name has control characters".to_owned(),
        ));
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}

/// `drive` trimmed, with a blank serial or port as none.
fn clean(drive: &DriveReport) -> DriveReport {
    let nonblank = |text: &Option<String>| {
        text.as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    DriveReport {
        device: drive.device.trim().to_owned(),
        vendor: drive.vendor.trim().to_owned(),
        model: drive.model.trim().to_owned(),
        serial: nonblank(&drive.serial),
        port: nonblank(&drive.port),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drive(serial: Option<&str>, port: Option<&str>) -> DriveReport {
        DriveReport {
            device: "/dev/sr0".to_owned(),
            vendor: "HL-DT-ST".to_owned(),
            model: "BD-RE BH16NS40".to_owned(),
            serial: serial.map(str::to_owned),
            port: port.map(str::to_owned),
        }
    }

    #[test]
    fn the_identity_prefers_the_serial_then_the_port_then_the_device() {
        let port = Some("pci-0000:00:17.0-ata-2");
        assert_eq!(
            identity(&drive(Some("K9"), port)),
            r#"["serial","HL-DT-ST","BD-RE BH16NS40","K9"]"#
        );
        assert_eq!(
            identity(&drive(None, port)),
            r#"["port","HL-DT-ST","BD-RE BH16NS40","pci-0000:00:17.0-ata-2"]"#
        );
        assert_eq!(
            identity(&drive(None, None)),
            r#"["device","HL-DT-ST","BD-RE BH16NS40","/dev/sr0"]"#
        );
        // The device path doesn't matter when there is something better.
        let mut moved = drive(Some("K9"), port);
        moved.device = "/dev/sr1".to_owned();
        assert_eq!(identity(&moved), identity(&drive(Some("K9"), port)));
        assert_eq!(
            identity_by_device(&drive(Some("K9"), port)),
            identity(&drive(None, None))
        );
    }

    #[test]
    fn read_speeds_are_spelled_as_the_agent_reads_them() {
        for (given, stored) in [
            ("max", "max"),
            (" Drive ", "drive"),
            ("none", "none"),
            ("full", "full"),
            ("48", "48"),
            ("24x", "24"),
            ("370", "370"),
        ] {
            assert_eq!(normalise_speed(given).unwrap(), stored, "{given:?}");
        }
        for bad in ["", "0", "371", "fast", "4.5", "-4", "x"] {
            assert!(
                matches!(normalise_speed(bad), Err(ApiError::BadRequest(_))),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn names_are_normalised_and_checked() {
        assert_eq!(
            normalise_name("  Top bay ").unwrap().as_deref(),
            Some("Top bay")
        );
        assert_eq!(normalise_name("  ").unwrap(), None);
        for bad in ["a\u{7}b", &"x".repeat(NAME_MAX_CHARS + 1)] {
            assert!(
                matches!(normalise_name(bad), Err(ApiError::BadRequest(_))),
                "{bad:?}"
            );
        }
    }
}
